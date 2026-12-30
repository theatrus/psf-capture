"""Kill isolated simulators during a light, autofocus and a survey. Check restart evidence."""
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

    def call(self, path, data=None, *, console=False, refused=False):
        body = None if data is None else json.dumps(data).encode()
        req = Request(self.url + "/api/v1" + path, data=body,
                      headers={"Content-Type": "application/json"})
        if console:
            req.add_header("Sec-Fetch-Site", "same-origin")
            req.add_header("Origin", self.url)
        try:
            with urlopen(req, timeout=10) as response:
                assert not refused, f"{path} should have been rejected"
                return json.load(response)["data"]
        except HTTPError as e:
            if refused and 400 <= e.code < 500:
                return e.read()
            raise AssertionError(f"{path} {e.code} {e.read()}") from e

    def ready(self):
        if self.child.poll() is not None:
            raise RuntimeError(f"Daemon exited. See {self.home / 'server.log'}")
        try:
            with socket.create_connection(("127.0.0.1", self.port), timeout=0.05):
                return self.call("/devices")
        except (URLError, OSError):
            return False

    @contextmanager
    def daemon(self, *, survey_site=None):
        with socket.socket() as sock:
            sock.bind(("127.0.0.1", 0))
            self.port = sock.getsockname()[1]
            address = "127.0.0.1:" + str(self.port)
        self.url = "http://" + address
        args = [self.binary, "run", "--simulate", "--listen", address,
                "--data-dir", self.home, "--catalogs", self.home, "--quit-file", self.quit]
        if survey_site is not None:
            args.extend(["--regain-mount", "10micron", "--mount-simulate", "--site", survey_site])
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

    def inspect(self, *, online=False):
        source = ["--url", self.url] if online else ["--data-dir", self.home]
        reply = subprocess.run([self.binary, "recovery", *source, "--json"],
                               cwd=self.home, check=True, capture_output=True, timeout=15)
        return json.loads(reply.stdout)

    def run(self):
        return next(r for r in self.call("/exposures") if r["request"]["camera"] == "main-camera")

    def checked(self, phase):
        def finished():
            report = self.call("/recovery", console=True)
            return report if report["phase"] != "checking" else None
        report = until(finished, "restart checks did not finish", 45)
        assert report["phase"] == phase, report
        return report

    def confirm(self, report, **opts):
        body = {k: report[k] for k in ("session", "review")}
        return self.call("/recovery/confirm", body, **opts)

    def receipts(self):
        return self.rows("""SELECT json_extract(record,'$.issued'),json_extract(record,'$.file'),
                        json_extract(record,'$.frame.run_frame[1]') FROM journal
                        WHERE kind='frame_saved' AND device='main-camera' ORDER BY seq""")


def test(rig, tray=None):
    def indicator(expected):
        if tray is None:
            return
        check = subprocess.run([tray, "--check", "--port", str(rig.port)], timeout=8,
                               capture_output=True, encoding="utf-8", errors="replace")
        assert check.stdout.splitlines()[0] == expected, (check.stdout, check.stderr)
        assert check.returncode == (1 if expected == "Offline" else 0)
        print("Tray", check.stdout.strip().replace("\n", " / "), flush=True)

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
        assert rig.call("/activity")["active"] == 1
        indicator("Running")
        first = rig.receipts()[0]
        rig.crash()
        indicator("Offline")
        assert not rig.points()[0]["clean"]
        snapshot = rig.points()
        offline = rig.inspect()
        assert offline["current"]["session"] == original["session"]
        [interrupted] = offline["current"]["runs"]
        assert interrupted["saved"] == 1 and interrupted["total"] == 2 and interrupted["next_step"] == 2
        assert interrupted["work"]["frame"] == {"image_type": "light", "seconds": 6, "filter": None}
        assert offline["unfinished"][0]["action"] == "expose"
        assert offline["unfinished"][0]["device"] == "main-camera"
        assert rig.points() == snapshot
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
        print("Offline inspection preserved the checkpoint. Interrupted again before review", flush=True)

    with rig.daemon():
        _, pending = rig.points()
        assert pending["restarts"] == 2 and pending["previous"]["session"] == original["session"]
        assert lost[0] in pending["interrupted"]
        assert rig.run()["stage"]["stage"] == "paused"
        review = rig.checked("review")
        activity = rig.call("/activity")
        assert activity["recovery"] == "review" and activity["paused"] == 1, activity
        assert activity["interrupted_at_ms"] == pending["previous"]["at_ms"]
        assert not ({"review", "devices", "session", "origin", "runs"} & set(activity))
        indicator("Review restart")
        assert rig.inspect()["pending"]["previous"]["session"] == original["session"]
        public = rig.inspect(online=True)
        assert public["session"] == review["session"] and not public["review"]
        assert public["runs"][0]["work"] == interrupted["work"]
        assert review["restart"] == "same_boot" and original["uptime_seconds"] > 0
        assert rig.inspect()["restart"] == public["restart"] == "same_boot"
        assert review["origin"]["restarts"] == 2 and review["receipts"][0]["issued"] == first[0]
        assert review["review"] and not rig.call("/recovery")["review"]
        assert rig.confirm(review, refused=True)
        assert rig.call("/exposures/main-camera/resume", {}, refused=True)
        assert rig.call("/exposures/main-camera/step", {}, refused=True)
        # Change a setting after review. The old acceptance is no longer sufficient.
        rig.call("/devices/main-camera/commands", {"command": "set_camera", "gain": 120, "offset": None})
        rig.confirm(review, console=True)
        updated = rig.checked("review")
        assert any("Gain changed" in d["notes"] for d in updated["devices"])
        assert review["review"] != updated["review"]
        assert rig.confirm(review, console=True, refused=True)
        assert rig.call("/exposures/main-camera/resume", {}, refused=True)
        rig.confirm(updated, console=True)
        assert rig.checked("verified")["accepted"]
        assert rig.confirm(updated, console=True, refused=True)
        indicator("Paused")
        assert rig.points()[1] is None
        assert rig.run()["stage"]["stage"] == "paused"
        accepted = rig.rows("""SELECT json_extract(record,'$.decision.actor.source') FROM journal
                             WHERE kind='recovery' AND json_extract(record,'$.decision.accepted')=1""")
        assert accepted == [("console",)], accepted
        print("Refused API confirmation, changed readings and repeat confirmation", flush=True)
        rig.call("/exposures/main-camera/resume", {})
        until(lambda: rig.run()["stage"]["stage"] == "done", "run did not finish")
        saved = rig.receipts()
        assert len(saved) == 2 and saved[0] == first and [r[2] for r in saved] == [1, 2], saved
        assert saved[1][0] != lost[0]["issued"]
        print("Explicit resume. Receipt positions 1 and 2, original frame retained", flush=True)
    assert rig.points()[0]["clean"]
    with rig.daemon():
        ready = rig.checked("ready")
        assert ready["origin"]["previous"]["clean"] and rig.points()[1] is None
        assert rig.receipts() == saved
        print("Clean shutdown and fresh session verified", flush=True)
        rig.call("/devices/main-camera/commands", {"command": "set_camera", "gain": 100, "offset": None})

        def settled():
            current, _ = rig.points()
            return current if all(d["connected"] and not d["operation"] for d in current["devices"]) else None
        until(settled, "device readings missing")
        rig.crash()
    with rig.daemon():
        verified = rig.checked("verified")
        assert not verified["accepted"] and not verified["actions"]
        assert rig.points()[1] is None and rig.receipts() == saved
        print("An unchanged rig passed without intervention", flush=True)

    # Alter only the saved OS reading, never the host clock. Even with
    # matching settings an impossible elapsed time needs review.
    with closing(sqlite3.connect(rig.journal)) as db:
        point = rig.points()[0]
        point["uptime_seconds"] += 600
        point["clean"] = False
        db.execute("UPDATE rig_checkpoint SET current=?", (json.dumps(point),))
        db.commit()
    with rig.daemon():
        conflict = rig.checked("review")
        assert conflict["restart"] == "clock_mismatch"
        assert "Check system clock" in conflict["notes"] and not conflict["actions"]
        rig.confirm(conflict, console=True)
        assert rig.checked("verified")["accepted"]
        print("Uptime conflict held automatic recovery on an unchanged rig", flush=True)

    # Age the whole saved observation, keeping the session and equipment
    # timestamps consistent. An old matching rig still needs review.
    with closing(sqlite3.connect(rig.journal)) as db:
        point = rig.points()[0]
        gap = 16 * 60 * 1000
        point["started_ms"] -= gap
        point["at_ms"] -= gap
        for device in point["devices"]:
            if device["observed_ms"]:
                device["observed_ms"] -= gap
        point["clean"] = False
        db.execute("UPDATE rig_checkpoint SET current=?", (json.dumps(point),))
        db.commit()
    with rig.daemon():
        old = rig.checked("review")
        assert "Old checkpoint" in old["notes"] and not old["actions"]
        assert old["origin"]["previous"]["at_ms"] == point["at_ms"]
        rig.confirm(old, console=True)
        assert rig.checked("verified")["accepted"]
        assert rig.receipts() == saved
        print("A 16-minute gap needed a fresh decision", flush=True)

    # Only modify the stopped, disposable simulator. Test a system clock behind
    # the saved checkpoint without changing the workstation clock.
    with closing(sqlite3.connect(rig.journal)) as db:
        point = rig.points()[0]
        point["at_ms"] += 3600000
        point["clean"] = False
        db.execute("UPDATE rig_checkpoint SET current=?", (json.dumps(point),))
        db.commit()
    with rig.daemon():
        blocked = rig.checked("blocked")
        assert "Check system clock" in blocked["notes"] and blocked["review"] is None
        assert rig.confirm(blocked, console=True, refused=True)
        assert rig.points()[1]["previous"]["session"] == point["session"]
        assert not blocked["actions"]
        print("Clock rollback held the rig without any automatic command", flush=True)


def test_pending(rig):
    # A dark must neither run nor consume the actions queued for a light.
    with rig.daemon():
        until(lambda: all(d.get('state') for d in rig.call('/devices')), 'waiting for the simulated rig')
        rig.call("/exposures", {"camera": "main-camera", "steps": [
            {"seconds": 30, "count": 1, "image_type": "dark"},
            {"seconds": 2, "count": 1, "image_type": "light", "filter": "L"}],
            "rounds": 2, "center_on": {
                "name": "Bench target", "ra_hours": 5, "dec_degrees": 15, "seconds": 0.2}})
        until(lambda: any((d.get("running") or {}).get("image_type") == "dark"
                          for d in rig.call("/devices")), "waiting for a dark")
        rig.call("/exposures/main-camera/focus", {
            "camera": "main-camera", "step": 80, "seconds": 1, "save": False})
        rig.call("/exposures/main-camera/action", "recenter")

        def queued():
            runs = rig.points()[0]["runs"]
            if runs and runs[0].get("work", {}).get("action") == "recenter":
                return runs[0]
        before = until(queued, "pending work absent from checkpoint")
        rig.crash()
        assert before["target"] == "Bench target" and before["total"] == 4
        work = {"frame": {"image_type": "dark", "seconds": 30, "filter": None},
                "focus": True, "action": "recenter"}
        assert before["work"] == work
        assert rig.inspect()["current"]["runs"][0] == before
        cli = subprocess.run([rig.binary, "recovery", "--data-dir", rig.home],
                             cwd=rig.home, check=True, capture_output=True, timeout=15)
        assert b"Bench target" in cli.stdout and b"AF  Recenter" in cli.stdout
        assert b"frame  1 of 4" in cli.stdout and b"Dark  30 s" in cli.stdout
    with rig.daemon():
        report = rig.checked("verified")
        assert not report["accepted"] and report["origin"]["interrupted"][0]["action"] == "expose"
        [recovered] = report["runs"]
        assert recovered["work"] == work and recovered["next_step"] == 1
        assert recovered["stage"]["stage"] == "paused"
        assert rig.run()["action_next"] == "recenter" and rig.run()["focus_next"]
        assert not rig.receipts()
        print("Queued AF and recenter preserved through a dark with the original target", flush=True)


def test_newer_write(rig):
    with rig.daemon():
        rig.call("/devices/main-camera/commands", {"command": "set_camera", "gain": 100, "offset": None})
        rig.crash()
    # Simulate the clock jumping ahead for one successful command and
    # correcting before its completion and the next rig heartbeat.
    current, _ = rig.points()
    issued, = rig.rows("SELECT seq FROM journal WHERE kind='command_issued' ORDER BY seq DESC LIMIT 1")[0]
    seq, last = rig.rows("SELECT seq,at_ms FROM journal ORDER BY seq DESC LIMIT 1")[0]
    assert seq > issued > current["first_seq"]
    current["through"] = min(current["through"], issued - 1)
    future = int(time.time() * 1000) + 10 * 60_000
    with closing(sqlite3.connect(rig.journal)) as db:
        db.execute("UPDATE journal SET at_ms=? WHERE seq=?", (future, issued))
        db.execute("UPDATE rig_checkpoint SET current=? WHERE id=1", (json.dumps(current),))
        db.commit()
    tail = {"seq": seq, "at_ms": last, "latest_ms": future}
    assert rig.inspect()["last_write"] == tail
    for restarts in (1, 2):
        with rig.daemon():
            report = rig.checked("blocked")
            assert "Check system clock" in report["notes"] and report["actions"] == []
            assert report["origin"]["last_write"] == tail
            assert report["origin"]["restarts"] == restarts
            assert not report["review"] and not report["origin"]["interrupted"]
            assert rig.inspect()["last_write"] == tail
            rig.crash()
    print("A future command before a newer journal entry held both restarts", flush=True)


def test_focus(rig):
    def commands():
        return rig.rows("""SELECT seq, device, json_extract(record,'$.command.command')
                           FROM journal WHERE kind='command_issued' ORDER BY seq""")

    with rig.daemon():
        focus = rig.call("/autofocus", {"camera": "main-camera", "step": 80, "seconds": 4, "save": False})
        # The first frame is at the start position. Wait until the focuser
        # has moved and the camera is exposing at a different position.
        def stepped():
            seqs = commands()
            return seqs if (any(row[2] == "move_focuser" for row in seqs)
                            and seqs[-1][2] == "expose") else None

        before = until(stepped, "no exposure after a focus move", 45)
        rig.crash()
        entry, at = rig.rows("SELECT seq, at_ms FROM journal WHERE kind='autofocus_started'")[0]
        assert not rig.rows("SELECT seq FROM journal WHERE kind='autofocus_finished'")
        offline = rig.inspect()
        task = {"seq": entry, "at_ms": at, "started_at_ms": at, "camera": "main-camera",
                "device": "focuser", "task": {"kind": "autofocus", "start_position": focus["start_position"]}}
        assert offline["tasks"] == [task], offline
        assert all(i["device"] != "focuser" for i in offline["unfinished"])

    with rig.daemon():
        review = rig.checked("review")
        assert review["origin"]["tasks"] == [task] and "Check focus" in review["notes"]
        assert commands() == before
        rig.crash()
    with rig.daemon():
        again = rig.checked("review")
        assert again["origin"]["tasks"] == [task] and again["origin"]["restarts"] == 2
        assert rig.inspect(online=True)["origin"]["tasks"] == rig.inspect()["tasks"] == [task]
        rig.confirm(again, console=True)
        assert rig.checked("verified")["accepted"]
        assert commands() == before and not rig.inspect()["tasks"]
        print("Two restarts retained the focus origin and time without moving the focuser", flush=True)


def test_survey(rig):
    # A simulated 10Micron and a fictitious site near local midnight.
    longitude = (180 - (time.time() % 86400) / 240 + 360) % 360 - 180
    site = f"40,{longitude}"

    def device(name):
        return next(d for d in rig.call("/devices") if d["id"] == name)

    def commands():
        return rig.rows("""SELECT seq,device,json_extract(record,'$.command.command')
                           FROM journal WHERE kind='command_issued'
                           AND json_extract(record,'$.command.command') IN ('slew','expose')
                           ORDER BY seq""")

    with rig.daemon(survey_site=site):
        mount = until(lambda: device("mount")["state"], "simulated mount connection")
        assert "GM1000HPS" in mount["model"]
        if mount["parked"]:
            rig.call("/devices/mount/commands", {"command": "unpark"})
        rig.call("/devices/mount/commands", {"command": "tracking", "enabled": True})
        rig.call("/devices/mount/commands", {"command": "slew", "ra_hours": 8, "dec_degrees": 40})

        def settled():
            at = device("mount")["state"]
            return at["tracking"] and not at["slewing"] and abs(at["ra_hours"] - 8) < 0.01

        until(settled, "first slew")
        grid = rig.call("/survey/check", {"camera": "main-camera", "seconds": 10})
        rig.call("/survey", {"action": "start", "id": grid["id"]})
        until(lambda: (device("main-camera").get("running") or {}).get("command") == "expose",
              "survey exposure", 45)
        stage = rig.call("/survey")["stage"]
        assert stage == {"stage": "solving", "point": 1}, stage
        rig.crash()
        at = rig.rows("SELECT at_ms FROM journal WHERE kind='pointing_survey' ORDER BY seq DESC LIMIT 1")[0][0]
        before = commands()
        assert [c[-1] for c in before] == ["slew", "slew", "expose"], before
    with rig.daemon(survey_site=site):
        until(lambda: rig.call("/recovery")["phase"] != "checking", "equipment checks", 45)
        recovery = rig.call("/recovery")
        item, = recovery["origin"]["tasks"]
        assert item["task"] == {"kind": "survey", "stage": stage} and item["at_ms"] == at
        assert "Check survey position" in recovery["notes"]
        report = rig.call("/survey")
        assert report["id"] == grid["id"] and report["stage"]["stage"] == "failed", report["stage"]
        assert report["interrupted"] == {"stage": stage, "at_ms": at}
        assert report["points"][0]["path"]["lowest_deg"] >= 15
        assert not report.get("review") and not report["points"][0].get("sample")
        assert commands() == before
        print("Recovered the first 10Micron survey field and time without replay", flush=True)


if __name__ == "__main__":
    cli = ArgumentParser(description=__doc__)
    cli.add_argument("--binary", type=Path, required=True)
    cli.add_argument("--tray", type=Path, help="Check the optional desktop indicator without a display")
    args = cli.parse_args()
    target = Path(__file__).resolve().parents[1] / "target"
    target.mkdir(exist_ok=True)
    test(Rig(target, args.binary.resolve()), args.tray.resolve() if args.tray else None)
    test_pending(Rig(target, args.binary.resolve()))
    test_newer_write(Rig(target, args.binary.resolve()))
    test_focus(Rig(target, args.binary.resolve()))
    test_survey(Rig(target, args.binary.resolve()))
