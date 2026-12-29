"""Exercise a local simulator-only INDI server in a private Linux network."""

import os
from pathlib import Path
import socket
import subprocess
import sys
import tempfile
import time


def connect_telescope(process, port):
    # Older versions of the CCD simulator need a telescope position.
    deadline = time.monotonic() + 10
    while time.monotonic() < deadline and process.poll() is None:
        try:
            client = socket.create_connection(("127.0.0.1", port), timeout=5)
        except ConnectionRefusedError:
            time.sleep(0.1)
            continue
        with client:
            client.sendall(
                b"<getProperties version='1.7' device='Telescope Simulator'/>\n"
                b"<newSwitchVector device='Telescope Simulator' name='CONNECTION'>"
                b"<oneSwitch name='CONNECT'>On</oneSwitch></newSwitchVector>\n"
            )
            data = b""
            while len(data) < 2**20 and time.monotonic() < deadline:
                chunk = client.recv(8192)
                if not chunk:
                    break
                data += chunk
                if b"EQUATORIAL_EOD_COORD" in data:
                    return
        break
    raise RuntimeError("No telescope simulator")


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
                connect_telescope(server, port)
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
