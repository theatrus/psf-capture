"""Kill an isolated simulator in mid-light and check restart evidence."""
from argparse import ArgumentParser
from contextlib import closing, contextmanager
import json
import os
from pathlib import Path
import socket
import sqlite3
import subprocess
import tempfile
import time
from urllib.error import HTTPError, URLError
from urllib.request import Request, urlopen


def until(read, reason, seconds=30):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        result = read()
        if result:
            return result
        time.sleep(0.075)
    raise AssertionError(reason)


class Rig:
    def __init__(self, root, binary):
        self.home = Path(tempfile.mkdtemp(prefix="restart-", dir=root))
        self.binary = binary
        self.journal = self.home / "journal.sqlite"
        self.quit = self.home / "quit"
        self.child = None
        print("Evidence in", self.home, flush=True)

    def call(self, path, data=None):
        body = None if data is None else json.dumps(data).encode()
        req = Request(self.url + "/api/v1" + path, data=body,
                      headers={"Content-Type": "application/json"})
        try:
            with urlopen(req, timeout=10) as response:
                return json.load(response)["data"]
        except HTTPError as e:
            raise AssertionError(f"{path} {e.code} {e.read()}") from e

    def ready(self):
        if self.child.poll() is not None:
            raise RuntimeError(f"Daemon exited. See {self.home / 'server.log'}")
        try:
            return self.call("/devices")
        except URLError:
            return False

    @contextmanager
    def daemon(self):
        with socket.socket() as sock:
            sock.bind(("127.0.0.1", 0))
            address = "127.0.0.1:" + str(sock.getsockname()[1])
        self.url = "http://" + address
        args = [self.binary, "run", "--simulate", "--listen", address,
                "--data-dir", self.home, "--catalogs", self.home, "--quit-file", self.quit]
        env = os.environ.copy()
        env.pop("PSF_CAPTURE_TOKEN", None)
        with (self.home / "server.log").open("ab") as log:
            self.child = subprocess.Popen(args, cwd=self.home, env=env,
                creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0),
                stdin=subprocess.DEVNULL, stdout=log, stderr=subprocess.STDOUT)
            try:
                until(self.ready, "daemon startup")
                yield self
            finally:
                if self.child.poll() is None:
                    self.quit.touch()
                    try:
                        if self.child.wait(timeout=30) != 0:
                            raise AssertionError("daemon shutdown failed")
                    except subprocess.TimeoutExpired:
                        self.crash()
                        raise

    def crash(self):
        self.child.kill()
        self.child.wait(timeout=10)

    def rows(self, statement, params=()):
        with closing(sqlite3.connect(self.journal.as_uri() + "?mode=ro", uri=True)) as db:
            return db.execute(statement, params).fetchall()

    def points(self):
        latest, pending = self.rows("SELECT current, pending FROM rig_checkpoint")[0]
        return json.loads(latest), json.loads(pending) if pending else None

    def run(self):
        return next(r for r in self.call("/exposures") if r["request"]["camera"] == "main-camera")

    def receipts(self):
        return self.rows("""SELECT json_extract(record,'$.issued'),json_extract(record,'$.file'),
                        json_extract(record,'$.frame.run_frame[1]') FROM journal
                        WHERE kind='frame_saved' AND device='main-camera' ORDER BY seq""")


def test(rig):
    with rig.daemon():
        rig.call("/exposures", {"camera": "main-camera", "steps": [
            {"seconds": 0.25, "count": 1, "image_type": "light"},
            {"seconds": 6, "count": 1, "image_type": "light"}]})

        def second_light():
            current, _ = rig.points()
            exposures = [d for d in current["devices"] if d["id"] == "main-camera"]
            return current if (len(rig.receipts()) == 1 and current["runs"]
                and current["runs"][0]["saved"] == 1 and exposures
                and exposures[0]["operation"] == "expose") else None

        original = until(second_light, "no live checkpoint on second exposure")
        first = rig.receipts()[0]
        rig.crash()
        assert not rig.points()[0]["clean"]
        print("Killed during light 2. Last device evidence", original["at_ms"], flush=True)

    with rig.daemon():
        current, pending = rig.points()
        assert current["session"] != original["session"]
        assert pending["previous"]["session"] == original["session"]
        lost = [a for a in pending["interrupted"] if a["action"] == "expose"]
        assert len(lost) == 1 and lost[0]["device"] == "main-camera", lost
        assert rig.run()["stage"]["stage"] == "paused"
        assert rig.run()["taken"] == [1, 0]
        assert rig.receipts() == [first]
        rig.crash()
        print("Interrupted again before review", flush=True)

    with rig.daemon():
        _, pending = rig.points()
        assert pending["restarts"] == 2 and pending["previous"]["session"] == original["session"]
        assert lost[0] in pending["interrupted"]
        assert rig.run()["stage"]["stage"] == "paused"
        rig.call("/exposures/main-camera/resume", {})
        until(lambda: rig.run()["stage"]["stage"] == "done", "run did not finish")
        saved = rig.receipts()
        assert len(saved) == 2 and saved[0] == first and [r[2] for r in saved] == [1, 2], saved
        assert saved[1][0] != lost[0]["issued"]
        print("Explicit resume. Receipt positions 1 and 2, original frame retained", flush=True)
    assert rig.points()[0]["clean"]


if __name__ == "__main__":
    cli = ArgumentParser(description=__doc__)
    cli.add_argument("--binary", type=Path, required=True)
    args = cli.parse_args()
    target = Path(__file__).resolve().parents[1] / "target"
    target.mkdir(exist_ok=True)
    test(Rig(target, args.binary.resolve()))
