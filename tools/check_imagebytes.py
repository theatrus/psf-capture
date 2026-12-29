"""Measure a release build on one 60 MP Alpaca ImageBytes transfer.

Run after cargo build --locked --release -p capture-driver-alpaca --example transfer.
A loopback camera serves the same deterministic image on all platforms.
Only the Rust client contributes to peak resident memory.
"""

import json
import os
import platform
import struct
import subprocess
import sys
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import parse_qs, urlsplit

ROOT = Path(__file__).resolve().parents[1]
TARGET = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target"))
CLIENT = TARGET / "release/examples" / ("transfer.exe" if os.name == "nt" else "transfer")
WIDTH, HEIGHT = 10_000, 6_000
HEADER = struct.pack("<11I", 1, 0, 0, 1, 44, 2, 8, 2, WIDTH, HEIGHT, 0)
# ImageBytes stores a column at a time. Vary both coordinates.
STRIP = b"".join(struct.pack("<H", (4000 * x + y) % 65536) for x in range(16) for y in range(HEIGHT))


class Camera(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    properties = {
        "connected": True, "name": "ASCOM transfer fixture", "interfaceversion": 4,
        "camerastate": 0, "cameraxsize": WIDTH, "cameraysize": HEIGHT,
        "cansetccdtemperature": False, "canabortexposure": True,
        "maxbinx": 1, "maxbiny": 1, "binx": 1, "biny": 1, "sensortype": 0,
        "startx": 0, "starty": 0, "numx": WIDTH, "numy": HEIGHT,
        "imageready": True, "lastexposureduration": 0.01,
    }

    def log_message(self, *_):
        pass

    def reply(self, body):
        encoded = json.dumps(body).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(encoded)))
        self.end_headers()
        self.wfile.write(encoded)

    def do_GET(self):
        parsed = urlsplit(self.path)
        assert parsed.path.startswith("/api/v1/camera/0/")
        method = parsed.path.split("/")[-1]
        if method == "imagearray":
            assert self.headers["Accept"] == "application/imagebytes"
            self.send_response(200)
            self.send_header("Content-Type", "application/imagebytes")
            self.send_header("Content-Length", str(len(HEADER) + 2 * WIDTH * HEIGHT))
            self.end_headers()
            data = bytearray(HEADER)
            transaction = parse_qs(parsed.query)["ClientTransactionID"][0]
            struct.pack_into("<I", data, 8, int(transaction))
            self.wfile.write(data)
            for _ in range(WIDTH // 16):
                self.wfile.write(STRIP)
        elif method in self.properties:
            self.reply({"Value": self.properties[method]})
        else:
            self.reply({"ErrorNumber": 1024})

    def do_PUT(self):
        assert self.path == "/api/v1/camera/0/startexposure"
        self.rfile.read(int(self.headers["Content-Length"]))
        self.reply({"ErrorNumber": 0})


def peak_bytes(client):
    if os.name == "nt":
        import ctypes
        from ctypes import wintypes

        class Counters(ctypes.Structure):
            _fields_ = [
                ("cb", wintypes.DWORD),
                ("PageFaultCount", wintypes.DWORD),
                ("PeakWorkingSetSize", ctypes.c_size_t),
                ("rest", ctypes.c_size_t * 7),
            ]

        info = Counters()
        info.cb = ctypes.sizeof(info)
        get = ctypes.WinDLL("psapi", use_last_error=True).GetProcessMemoryInfo
        get.argtypes = [wintypes.HANDLE, ctypes.POINTER(Counters), wintypes.DWORD]
        if not get(int(client._handle), ctypes.byref(info), info.cb):
            raise ctypes.WinError(ctypes.get_last_error())
        return info.PeakWorkingSetSize

    import resource

    # Exactly one child. macOS reports bytes and Linux reports KiB.
    return resource.getrusage(resource.RUSAGE_CHILDREN).ru_maxrss * (
        1 if sys.platform == "darwin" else 1024
    )


def main():
    with ThreadingHTTPServer(("127.0.0.1", 0), Camera) as server:
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            args = [str(CLIENT), str(server.server_port)]
            with subprocess.Popen(args, stdout=subprocess.PIPE, text=True) as client:
                try:
                    stdout, _ = client.communicate(timeout=90)
                except subprocess.TimeoutExpired:
                    client.kill()
                    client.wait()
                    raise
                if client.returncode:
                    raise subprocess.CalledProcessError(client.returncode, args)
                result = json.loads(stdout)
                result.update(
                    platform=platform.system(), machine=platform.machine(),
                    peak_mib=round(peak_bytes(client) / (1024 * 1024), 2),
                )
        finally:
            server.shutdown()
            thread.join()
    assert result["pixels"] == WIDTH * HEIGHT
    assert result["peak_mib"] >= 100
    print(json.dumps(result, sort_keys=True))


if __name__ == "__main__":
    main()
