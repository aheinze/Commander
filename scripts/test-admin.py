#!/usr/bin/env python3
"""Exercise administrator access through the real GVfs and PolicyKit services.

The test runs as an ordinary user inside disposable containers with a policy of
their own. It never asks for, or uses, administrator rights on this computer.
"""
import argparse
from concurrent.futures import ThreadPoolExecutor
import json
import os
from pathlib import Path
import shutil
import subprocess
import time

TEST = "app::administrator::tests::live_admin_service_handles_protected_files"
CLIENT_IMAGE = "localhost/commander-remote-client:dev"
# Mode → PolicyKit's answers for starting GVfs's service and for its steps.
MODES = {"grant": ("YES", "YES"), "refuse": ("NO", "NO"), "revoke": ("YES", "NO")}
PREPARE = r"""
set -e
mkdir -p /run/dbus /etc/polkit-1/rules.d
cat > /etc/polkit-1/rules.d/00-commander-test.rules <<RULES
polkit.addRule(function(action, subject) {
    if (action.id == "org.gtk.vfs.file-operations-helper") return polkit.Result.$HELPER;
    if (action.id == "org.gtk.vfs.file-operations") return polkit.Result.$STEPS;
});
RULES
dbus-daemon --system --fork
/usr/lib/polkit-1/polkitd --no-debug > /tmp/polkitd.log 2>&1 &
for attempt in $(seq 100); do
    dbus-send --system --print-reply --dest=org.freedesktop.DBus / \
        org.freedesktop.DBus.NameHasOwner string:org.freedesktop.PolicyKit1 | grep -q 'boolean true' && break
    sleep 0.05
done
id tester > /dev/null 2>&1 || useradd --uid 1000 --create-home tester
mkdir -p /srv/box/secret /srv/box/owned /run/user/1000
chown 1000:1000 /run/user/1000
chmod 700 /run/user/1000
cd /srv/box
echo original > conf && chown 12:34 conf && chmod 640 conf
echo original > acl && chown 12:34 acl && chmod 640 acl
echo tool > tool && chmod 4755 tool
echo original > special && chmod 6755 special
echo secret > secret/file && chmod 700 secret
ln -s secret/file link
chown 50:51 owned
exec setpriv --reuid 1000 --regid 1000 --clear-groups env HOME=/home/tester USER=tester \
    XDG_RUNTIME_DIR=/run/user/1000 GIO_USE_VFS=gvfs GIO_USE_VOLUME_MONITOR=unix GVFS_DISABLE_FUSE=1 \
    RUST_BACKTRACE=1 COMMANDER_ADMIN_TEST="$MODE" \
    dbus-run-session -- timeout --kill-after=5s 60s /commander-tests "$TEST" \
    --exact --ignored --test-threads=1 --nocapture
"""


def run(runtime, binary, mode, output):
    helper, steps = MODES[mode]
    name = f"commander-admin-{mode}-{os.getpid()}"
    environment = {"MODE": mode, "HELPER": helper, "STEPS": steps, "TEST": TEST}
    started = time.monotonic()
    with (output / f"{mode}.log").open("w") as log:
        try:
            # GVfs's service gives up every capability except a few file ones;
            # DAC_READ_SEARCH is the one that containers do not have by default.
            result = subprocess.run(
                [runtime, "run", "--rm", "--name", name, "--network", "none", "--cap-add", "DAC_READ_SEARCH",
                 "--security-opt", "label=disable", "--tmpfs", "/mnt/other:mode=755",
                 "--volume", f"{binary}:/commander-tests:ro",
                 *(option for key, value in environment.items() for option in ("--env", f"{key}={value}")),
                 CLIENT_IMAGE, "bash", "-c", PREPARE],
                stdout=log, stderr=subprocess.STDOUT, timeout=90).returncode
        except subprocess.TimeoutExpired:
            result = 124
            subprocess.run([runtime, "rm", "--force", name], stdout=log, stderr=subprocess.STDOUT)
    return mode, {"exit_code": result, "seconds": round(time.monotonic() - started, 1)}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path)
    parser.add_argument("--runtime", default="podman", choices=["podman", "docker"])
    args = parser.parse_args()
    if not shutil.which(args.runtime):
        parser.error(f"{args.runtime} is required")
    root = Path(__file__).resolve().parents[1]
    output = (args.output or root / "target/admin-tests" / f"{time.strftime('%Y%m%d-%H%M%S')}-{os.getpid()}").resolve()
    output.mkdir(parents=True, exist_ok=False)
    build = subprocess.run(["cargo", "test", "--package", "dualpane-app", "--locked", "--no-run", "--message-format=json"],
                           cwd=root, text=True, stdout=subprocess.PIPE)
    (output / "build.jsonl").write_text(build.stdout)
    if build.returncode:
        print(build.stdout)
        return build.returncode
    binaries = [item["executable"] for item in map(json.loads, build.stdout.splitlines())
                if item.get("reason") == "compiler-artifact" and item.get("executable") and item["profile"]["test"]]
    if len(binaries) != 1:
        raise RuntimeError("Expected exactly one app test executable")
    binary = output / "commander-tests"
    shutil.copy2(binaries[0], binary)
    fixture = root / "scripts/remote-fixture"
    with (output / "client-image.log").open("w") as log:
        subprocess.run([args.runtime, "build", "--tag", CLIENT_IMAGE, "--file", str(fixture / "Containerfile.client"),
                        str(fixture)], stdout=log, stderr=subprocess.STDOUT, check=True)
    with ThreadPoolExecutor() as pool:
        results = dict(pool.map(lambda mode: run(args.runtime, binary, mode, output), MODES))
    for mode, result in results.items():
        print(f"{'FAIL' if result['exit_code'] else 'PASS'}: administrator access, {mode} ({output / f'{mode}.log'})")
    failed = any(result["exit_code"] for result in results.values())
    (output / "results.json").write_text(json.dumps({"test": TEST, "modes": results}, indent=2) + "\n")
    print(f"{'FAIL' if failed else 'PASS'}: administrator checks. Logs: {output}")
    return 1 if failed else 0


if __name__ == "__main__":
    raise SystemExit(main())
