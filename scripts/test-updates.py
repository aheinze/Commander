#!/usr/bin/env python3
"""Install an update through the real PolicyKit and package managers.

Everything runs in disposable containers, with a signing key made for this run.
It never asks for, or uses, administrator rights on this computer.
"""
import argparse
from concurrent.futures import ThreadPoolExecutor
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parents[1]
NEW = "99.0.0"
# Image, package suffix, tools to install, and how to build and install a package.
# The tools go into an image of their own, so only the first run downloads them.
DISTRIBUTIONS = {
    "fedora": ("registry.fedoraproject.org/fedora:44", "rpm",
               "dnf install -y --setopt=install_weak_deps=False gtk4 libadwaita polkit dbus-daemon openssl rpm-build", r"""
package() {
    cat > /tmp/commander.spec <<SPEC
Name: commander
Version: $1
Release: 1
Summary: Update test
License: MIT
AutoReqProv: no
%define _binary_payload w1.gzdio
%define __os_install_post %{nil}
%description
Update test
%install
install -Dm755 $2 %{buildroot}/usr/bin/commander
%files
/usr/bin/commander
SPEC
    rpmbuild -bb --define "_rpmdir $3" /tmp/commander.spec
}
install_old() { dnf install -y /old/*/*.rpm; }
"""),
    "ubuntu": ("docker.io/library/ubuntu:26.04", "deb",
               "apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends "
               "libgtk-4-1 libadwaita-1-0 pkexec polkitd dbus openssl", r"""
package() {
    install -Dm755 "$2" /tmp/stage/usr/bin/commander
    mkdir -p /tmp/stage/DEBIAN "$3"
    printf 'Package: commander\nVersion: %s-1\nArchitecture: %s\nMaintainer: Test <test@example.org>\nDescription: Update test\n' \
        "$1" "$(dpkg --print-architecture)" > /tmp/stage/DEBIAN/control
    dpkg-deb -Zgzip -z1 --build /tmp/stage "$3/commander.deb"
}
install_old() { apt-get install -y /old/commander.deb; }
"""),
    "arch": ("docker.io/library/archlinux:latest", "pkg.tar.zst",
             "pacman -Syu --noconfirm gtk4 libadwaita polkit dbus openssl", r"""
package() {
    install -Dm755 "$2" /tmp/stage/usr/bin/commander
    mkdir -p "$3"
    printf 'pkgname = commander\npkgver = %s-1\npkgdesc = Update test\nsize = 1\narch = %s\n' "$1" "$(uname -m)" > /tmp/stage/.PKGINFO
    (cd /tmp/stage && bsdtar --zstd -cf "$3/commander.pkg.tar.zst" .PKGINFO usr)
}
install_old() { pacman -U --noconfirm /old/commander.pkg.tar.zst; }
"""),
}
CHECK = r"""
printf '#!/bin/sh\necho "Commander %s"\n' "$NEW" > /tmp/new-commander
package "$OLD" /commander /old
package "$NEW" /tmp/new-commander /new
install_old
test "$(commander --version)" = "Commander $OLD"

useradd --create-home granted
useradd --create-home refused
mkdir -p /run/dbus /etc/polkit-1/rules.d /update
cat > /etc/polkit-1/rules.d/00-commander-test.rules <<'RULES'
polkit.addRule(function(action, subject) {
    if (action.id == "org.freedesktop.policykit.exec")
        return subject.user == "granted" ? polkit.Result.YES : polkit.Result.NO;
});
RULES
dbus-daemon --system --fork
/usr/lib/polkit-1/polkitd --no-debug > /tmp/polkitd.log 2>&1 &
for attempt in $(seq 100); do
    dbus-send --system --print-reply --dest=org.freedesktop.DBus / \
        org.freedesktop.DBus.NameHasOwner string:org.freedesktop.PolicyKit1 | grep -q 'boolean true' && break
    sleep 0.05
done

name=commander-$NEW.$SUFFIX
cp "$(find /new -name "*.$SUFFIX")" "/update/$name"
case $SUFFIX in pkg.tar.zst) format=arch ;; *) format=$SUFFIX ;; esac
printf '{"schema":1,"repository":"aheinze/Commander","version":"%s","tag":"v%s","commit":"%040d","assets":[{"name":"%s","architecture":"%s","format":"%s","size":%s,"sha256":"%s","glibc_minimum":"2.35"}]}' \
    "$NEW" "$NEW" 0 "$name" "$(uname -m)" "$format" "$(stat -c %s "/update/$name")" \
    "$(sha256sum "/update/$name" | cut -d ' ' -f 1)" > /update/update.json
openssl pkeyutl -sign -rawin -inkey /private.pem -in /update/update.json -out /update/update.json.sig
cp -r /update /changed
echo changed >> "/changed/$name"
chmod -R a+rX /update /changed

# Expects the exit code, then the user and the folder with the update.
attempt() {
    code=0
    setpriv --reuid "$2" --regid "$2" --clear-groups pkexec --disable-internal-agent \
        /usr/bin/commander --install-update "$NEW" "$3" || code=$?
    echo "RESULT $2 $3: exit code $code"
    test "$code" = "$1"
}
attempt 127 refused /update
attempt 1 granted /changed
test "$(commander --version)" = "Commander $OLD"
attempt 0 granted /update
test "$(commander --version)" = "Commander $NEW"
echo "RESULT installed"
"""


def run(runtime, name, binary, key, version, output):
    base, suffix, tools, package = DISTRIBUTIONS[name]
    image = f"localhost/commander-update-{name}:dev"
    container = f"commander-update-{name}-{os.getpid()}"
    started = time.monotonic()
    with (output / f"{name}.log").open("w") as log:
        try:
            subprocess.run([runtime, "build", "--tag", image, "-"], input=f"FROM {base}\nRUN {tools}\n",
                           text=True, stdout=log, stderr=subprocess.STDOUT, timeout=600, check=True)
            # pkexec refuses a parent with process ID 1, which the shell has without --init.
            result = subprocess.run(
                [runtime, "run", "--rm", "--init", "--network", "none", "--name", container,
                 "--security-opt", "label=disable",
                 "--volume", f"{binary}:/commander:ro", "--volume", f"{key}:/private.pem:ro",
                 "--env", f"OLD={version}", "--env", f"NEW={NEW}", "--env", f"SUFFIX={suffix}",
                 image, "bash", "-euxc", package + CHECK],
                stdout=log, stderr=subprocess.STDOUT, timeout=120).returncode
        except subprocess.CalledProcessError as error:
            result = error.returncode
        except subprocess.TimeoutExpired:
            result = 124
            subprocess.run([runtime, "rm", "--force", container], stdout=log, stderr=subprocess.STDOUT)
    print(f"{'PASS' if result == 0 else 'FAIL'}: {name} in {time.monotonic() - started:.0f}s", flush=True)
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--runtime", default="podman")
    parser.add_argument("--only", choices=DISTRIBUTIONS, action="append", help="Run only this distribution")
    args = parser.parse_args()
    missing = [tool for tool in ("cargo", "openssl", "strip", args.runtime) if shutil.which(tool) is None]
    if missing:
        parser.error("Missing tools: " + ", ".join(missing))
    output = ROOT / "target/update-tests" / f"{time.strftime('%Y%m%d-%H%M%S')}-{os.getpid()}"
    output.mkdir(parents=True)
    print(f"Update test artifacts: {output}", flush=True)
    with tempfile.TemporaryDirectory() as directory:
        key, binary = Path(directory, "private.pem"), Path(directory, "commander")
        subprocess.run(["openssl", "genpkey", "-algorithm", "Ed25519", "-out", key], check=True)
        public = subprocess.run([sys.executable, ROOT / "packaging/update_manifest.py", "public-key", key],
                                check=True, capture_output=True, text=True).stdout.strip()
        subprocess.run(["cargo", "build", "--package", "dualpane-app", "--locked"], cwd=ROOT, check=True,
                       env=dict(os.environ, COMMANDER_UPDATE_PUBLIC_KEY=public))
        subprocess.run(["strip", "-o", binary, ROOT / "target/debug/commander"], check=True)
        version = subprocess.run([binary, "--version"], check=True, capture_output=True, text=True).stdout.split()[-1]
        with ThreadPoolExecutor() as pool:
            results = list(pool.map(lambda name: run(args.runtime, name, binary, key, version, output),
                                    args.only or DISTRIBUTIONS))
    return int(any(results))


if __name__ == "__main__":
    raise SystemExit(main())
