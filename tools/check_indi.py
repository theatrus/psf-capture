"""Exercise a local simulator-only INDI server in a private Linux network."""

import os
from pathlib import Path
import socket
import subprocess
import sys
import tempfile
import time
import xml.etree.ElementTree as ET


def wait_for_drivers(process, port):
    # indiserver can accept TCP before its child drivers are ready. Let
    # the Rust test connect the mount first, then the position-dependent CCD.
    missing = {
        "Telescope Simulator", "CCD Simulator", "Focuser Simulator", "Filter Simulator",
    }
    deadline = time.monotonic() + 15
    while time.monotonic() < deadline and process.poll() is None:
        try:
            client = socket.create_connection(("127.0.0.1", port), timeout=1)
        except ConnectionRefusedError:
            time.sleep(0.1)
            continue
        with client:
            parser = ET.XMLPullParser()
            parser.feed(b"<indi>")
            client.sendall(b"<getProperties version='1.7'/>\n")
            retry_at = min(deadline, time.monotonic() + 1)
            while time.monotonic() < retry_at:
                try:
                    chunk = client.recv(8192)
                except socket.timeout:
                    break  # Ask again, including drivers that started late.
                if not chunk:
                    break
                parser.feed(chunk)
                for _, element in parser.read_events():
                    if element.tag == "defSwitchVector" and element.get("name") == "CONNECTION":
                        missing.discard(element.get("device"))
                        if not missing:
                            return
                    element.clear()
    raise RuntimeError(f"Missing simulator controls: {sorted(missing)}")


def main():
    if os.geteuid() == 0 or {n for _, n in socket.if_nameindex()} != {"lo"}:
        raise SystemExit("Use a private network namespace as an unprivileged user")
    test = Path(sys.argv[1]).resolve(strict=True)
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        port = sock.getsockname()[1]
    with tempfile.TemporaryDirectory(prefix="capture-indi-") as home:
        env = dict(os.environ, HOME=home, INDI_SIMULATOR_PORT=str(port))
        with subprocess.Popen(
            [
                "indiserver", "-r", "0", "-p", str(port),
                "indi_simulator_telescope", "indi_simulator_ccd",
                "indi_simulator_focus", "indi_simulator_wheel",
            ],
            env=env, cwd=home,
        ) as server:
            try:
                wait_for_drivers(server, port)
                subprocess.run(
                    [test, "--ignored", "--nocapture"],
                    check=True, env=env, timeout=120, cwd=home,
                )
            finally:
                server.terminate()
                try:
                    server.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    server.kill()


if __name__ == "__main__":
    main()
