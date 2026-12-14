#!/usr/bin/env python3
"""Exercise real GVfs SMB, AFP and WebDAV mounts against disposable loopback servers."""
import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import time

TEST = "app::remote::live_tests::live_remote_rejects_bad_logins_and_round_trips_a_tree"
IMAGE = "localhost/commander-remote-fixture:dev"
CLIENT_IMAGE = "localhost/commander-remote-client:dev"
# Protocol → (URI scheme, container port, URI path to the shared folder).
PROTOCOLS = {
    "smb": ("smb", 445, "/files"),
    "afp": ("afp", 548, "/files"),
    "dav": ("dav", 8080, "/"),
}
# GVfs ignores the port in AFP addresses, so AFP needs host port 548 itself.
# Rootless runtimes usually cannot publish it; AFP then runs in a client
# container that shares the servers' network namespace (Containerfile.client).
FIXED_PORTS = {"afp": 548}


def uri(scheme, port, path, password):
    return f"{scheme}://commander:{password}@127.0.0.1:{port}{path}"


def wait_ready(runtime, container):
    deadline = time.monotonic() + 90
    while subprocess.run([runtime, "exec", container, "test", "-f", "/tmp/ready"],
                         stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL).returncode:
        if time.monotonic() > deadline:
            raise RuntimeError("Remote fixture servers did not start")
        time.sleep(0.25)


def published_port(runtime, container, port):
    mapping = subprocess.run([runtime, "port", container, f"{port}/tcp"], check=True, text=True,
                             stdout=subprocess.PIPE).stdout.split()[0]
    host, _, value = mapping.rpartition(":")
    if host != "127.0.0.1":
        raise RuntimeError(f"Fixture port {port} is not bound to loopback: {mapping}")
    return int(value)


def run_contained(runtime, root, server, binary, address, rejected, directory):
    """Runs the test in a GVfs client sharing the server container's network."""
    fixture = root / "scripts/remote-fixture"
    with (directory / "client-image.log").open("w") as log:
        subprocess.run([runtime, "build", "--tag", CLIENT_IMAGE, "--file", str(fixture / "Containerfile.client"),
                        str(fixture)], stdout=log, stderr=subprocess.STDOUT, check=True)
    environment = {
        "XDG_RUNTIME_DIR": "/tmp/run", "XDG_CONFIG_HOME": "/tmp/xdg/config", "XDG_CACHE_HOME": "/tmp/xdg/cache",
        "XDG_DATA_HOME": "/tmp/xdg/data", "XDG_STATE_HOME": "/tmp/xdg/state", "GIO_USE_VFS": "gvfs",
        "GIO_USE_VOLUME_MONITOR": "unix", "RUST_BACKTRACE": "1",
        "COMMANDER_REMOTE_TEST_URI": address, "COMMANDER_REMOTE_REJECTED_URI": rejected,
    }
    script = ("mkdir -m 700 -p /tmp/run /tmp/xdg/config /tmp/xdg/cache /tmp/xdg/data /tmp/xdg/state && "
              f"dbus-run-session -- timeout --kill-after=5s 180s /commander-tests {TEST} "
              "--exact --ignored --test-threads=1 --nocapture; "
              "status=$?; fusermount3 -u /tmp/run/gvfs 2>/dev/null; exit $status")
    options = [option for key, value in environment.items() for option in ("--env", f"{key}={value}")]
    # FUSE mounts in the client's own user namespace need the device and SYS_ADMIN there.
    with (directory / "test.log").open("w") as log:
        return subprocess.run(
            [runtime, "run", "--rm", "--network", f"container:{server}", "--device", "/dev/fuse",
             "--cap-add", "SYS_ADMIN", "--security-opt", "label=disable",
             "--volume", f"{binary}:/commander-tests:ro", *options, CLIENT_IMAGE, "sh", "-c", script],
            stdout=log, stderr=subprocess.STDOUT).returncode


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path)
    parser.add_argument("--runtime", default="podman", choices=["podman", "docker"])
    parser.add_argument("--protocols", default=",".join(PROTOCOLS),
                        help="comma-separated subset of " + ", ".join(PROTOCOLS))
    args = parser.parse_args()
    protocols = [name.strip() for name in args.protocols.split(",") if name.strip()]
    if not protocols or any(name not in PROTOCOLS for name in protocols):
        parser.error("Choose protocols from " + ", ".join(PROTOCOLS))
    for tool in (args.runtime, "dbus-run-session", "fusermount3"):
        if not shutil.which(tool):
            parser.error(f"{tool} is required")

    root = Path(__file__).resolve().parents[1]
    output = (args.output or root / "target/remote-tests" / f"{time.strftime('%Y%m%d-%H%M%S')}-{os.getpid()}").resolve()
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
    binary = str(output / "commander-tests")
    shutil.copy2(binaries[0], binary)

    fixture = root / "scripts/remote-fixture"
    with (output / "image.log").open("w") as log:
        subprocess.run([args.runtime, "build", "--tag", IMAGE, "--file", str(fixture / "Containerfile"), str(fixture)],
                       stdout=log, stderr=subprocess.STDOUT, check=True)
    container = f"commander-remotes-{os.getpid()}"
    contained = set()

    def start():
        ports = []
        for name, (_, port, _) in PROTOCOLS.items():
            if name in protocols and name not in contained:
                ports += ["--publish", f"127.0.0.1:{FIXED_PORTS.get(name, '')}:{port}"]
        with (output / "container.log").open("a") as log:
            return subprocess.run([args.runtime, "run", "--detach", "--rm", "--name", container, *ports, IMAGE],
                                  stdout=subprocess.DEVNULL, stderr=log).returncode == 0

    if not start():
        contained = {name for name in protocols if name in FIXED_PORTS}
        if not contained:
            raise RuntimeError(f"Could not start the fixture container; see {output / 'container.log'}")
        subprocess.run([args.runtime, "rm", "--force", container], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        if not start():
            raise RuntimeError(f"Could not start the fixture container; see {output / 'container.log'}")
    results = {}
    try:
        wait_ready(args.runtime, container)
        for name in protocols:
            scheme, port, path = PROTOCOLS[name]
            directory = output / name
            if name in contained:
                directory.mkdir()
                print(f"INFO: {name.upper()} runs in a client container: {args.runtime} cannot publish "
                      f"127.0.0.1:{FIXED_PORTS[name]}, which GVfs requires")
                started = time.monotonic()
                result = run_contained(args.runtime, root, container, binary, uri(scheme, port, path, "test-password"),
                                       uri(scheme, port, path, "wrong-password"), directory)
                results[name] = {"exit_code": result, "seconds": round(time.monotonic() - started, 1),
                                 "client_container": True}
                print(f"{'PASS' if result == 0 else 'FAIL'}: {name.upper()} round trip ({directory / 'test.log'})")
                continue
            port = published_port(args.runtime, container, port)
            environment = os.environ.copy()
            for key in ("CONFIG", "CACHE", "DATA", "STATE"):
                location = directory / key.lower()
                location.mkdir(parents=True)
                environment[f"XDG_{key}_HOME"] = str(location)
            environment.update(
                COMMANDER_REMOTE_TEST_URI=uri(scheme, port, path, "test-password"),
                COMMANDER_REMOTE_REJECTED_URI=uri(scheme, port, path, "wrong-password"),
                GIO_USE_VFS="gvfs", GIO_USE_VOLUME_MONITOR="unix", RUST_BACKTRACE="1")
            environment.pop("GVFS_DISABLE_FUSE", None)
            environment.pop("DBUS_SESSION_BUS_ADDRESS", None)
            started = time.monotonic()
            # A private bus starts its own GVfs daemons and FUSE bridge in this runtime directory.
            with tempfile.TemporaryDirectory(prefix=f"commander-{name}-") as runtime:
                environment["XDG_RUNTIME_DIR"] = runtime
                with (directory / "test.log").open("w") as log:
                    result = subprocess.run(
                        ["dbus-run-session", "--", "timeout", "--kill-after=5s", "180s", binary, TEST,
                         "--exact", "--ignored", "--test-threads=1", "--nocapture"],
                        env=environment, stdout=log, stderr=subprocess.STDOUT)
                subprocess.run(["fusermount3", "-u", str(Path(runtime) / "gvfs")],
                               stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            results[name] = {"exit_code": result.returncode, "seconds": round(time.monotonic() - started, 1)}
            print(f"{'PASS' if result.returncode == 0 else 'FAIL'}: {name.upper()} round trip ({directory / 'test.log'})")
    finally:
        with (output / "servers.log").open("w") as log:
            for server in ("smbd", "netatalk", "wsgidav"):
                log.write(f"==> {server}\n")
                log.flush()
                subprocess.run([args.runtime, "exec", container, "cat", f"/var/log/{server}.log"],
                               stdout=log, stderr=subprocess.STDOUT)
        subprocess.run([args.runtime, "stop", "--time", "2", container],
                       stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    failed = [name for name, result in results.items() if result["exit_code"]]
    incomplete = failed or len(results) != len(protocols)
    (output / "results.json").write_text(json.dumps({"test": TEST, "protocols": results}, indent=2) + "\n")
    print(f"{'FAIL' if incomplete else 'PASS'}: remote checks. Logs: {output}")
    return 1 if incomplete else 0


if __name__ == "__main__":
    raise SystemExit(main())
