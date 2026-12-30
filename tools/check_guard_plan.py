"""Exercise a real Guard server and a temporary simulated rig over loopback.

Use Python 3.11+, a local psf-guard-cli and the debug binaries listed in
docs/director-matrix.md. All server state, catalog, credentials and images
live in a new temporary directory. There is no mode for a live observatory.
"""

import argparse
import hashlib
import json
import os
import platform
import secrets
import shutil
import socket
import sqlite3
import subprocess
import tempfile
import threading
import time
import uuid
from contextlib import ExitStack, closing, contextmanager
from http.cookiejar import CookieJar
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.error import HTTPError, URLError
from urllib.parse import parse_qs, urlsplit
from urllib.request import HTTPCookieProcessor, ProxyHandler, Request, build_opener

ROOT = Path(__file__).resolve().parent.parent
BIN = ROOT / "target" / "debug"
SUFFIX = ".exe" if platform.system() == "Windows" else ""


def require(ok, message):
    if not ok:
        raise ValueError(message)


def until(observe, condition, label, seconds=90):
    deadline = time.monotonic() + seconds
    while True:
        last = observe()
        if condition(last):
            return last
        if time.monotonic() >= deadline:
            raise TimeoutError(f"{label}: {str(last)[:400]}")
        time.sleep(0.4)


def free_port():
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


class Api:
    def __init__(self, port, prefix):
        self.address = f"127.0.0.1:{port}"
        self.origin = f"http://{self.address}"
        self.base = self.origin + prefix
        self.client = build_opener(ProxyHandler({}), HTTPCookieProcessor(CookieJar()))

    def __call__(self, path, data=None, method=None, *, console=False):
        url = self.origin + path if path.startswith("/api/") else self.base + path
        headers = {"Origin": self.origin, "Content-Type": "application/json"}
        if console:
            headers["Sec-Fetch-Site"] = "same-origin"
        body = None if data is None else json.dumps(data).encode()
        try:
            with self.client.open(
                Request(url, body, headers, method=method), timeout=20
            ) as reply:
                envelope = json.load(reply)
        except HTTPError as e:
            raise RuntimeError(f"{path} {e.code}: {e.read()[:500]}") from None
        if not envelope.get("success"):
            raise RuntimeError(f"{path} failed: {envelope.get('error')}")
        return envelope.get("data")

    def ready(self, path, process):
        for _ in range(250):
            if process.poll() is not None:
                raise RuntimeError(f"Server stopped with {process.returncode}")
            try:
                self(path)
                return
            except URLError:
                time.sleep(0.1)
        raise TimeoutError(path)


@contextmanager
def server(binary, args, cwd):
    with (cwd / "server.log").open("ab") as log:
        p = subprocess.Popen(
            [binary, *args],
            cwd=cwd,
            stdin=subprocess.DEVNULL,
            stdout=log,
            stderr=subprocess.STDOUT,
        )
        try:
            yield p
        finally:
            stop(p)


def stop(p):
    if p.poll() is None:
        p.terminate()
        try:
            p.wait(timeout=10)
        except subprocess.TimeoutExpired:
            p.kill()
            p.wait(timeout=10)


def new_id():
    return str(uuid.uuid4())


@contextmanager
def isolated_folder(parent):
    # The Windows watchdog can briefly hold the daemon's log after exit.
    directory = tempfile.TemporaryDirectory(prefix="guard-plan-", dir=parent)
    try:
        yield Path(directory.name)
    finally:
        for attempt in range(101):
            try:
                directory.cleanup()
                break
            except PermissionError:
                if not SUFFIX or attempt == 100:
                    raise
                time.sleep(0.1)


def guard_fixture(tmp, stack, binary):
    work = tmp / "guard"
    work.mkdir()
    images = work / "images"
    images.mkdir()
    cache = work / "cache"
    cache.mkdir()
    registry = work / "bench.json"
    catalog = work / "Dome.sqlite"
    user = "observer"
    secret = work / "login"
    password = secrets.token_hex(30)
    options = {"cwd": work, "stdout": subprocess.DEVNULL}
    subprocess.run(
        [binary, "create-db", "--no-register", catalog, images], check=True, **options
    )
    secret.write_text(password, encoding="utf-8")
    subprocess.run(
        [
            binary,
            "users",
            "add",
            user,
            "--role",
            "read-write",
            "--password-file",
            secret,
            "--registry",
            registry,
        ],
        check=True,
        **options,
    )
    secret.unlink()
    port = free_port()
    g = Api(port, "/api/director/v1")
    args = [
        "server",
        "--allow-database-management",
        "--host",
        "127.0.0.1",
        "--port",
        str(port),
        "--registry",
        registry,
        "--cache-dir",
        cache,
        catalog,
        images,
    ]

    def launch():
        process = stack.enter_context(server(binary, args, work))
        g.ready("/api/auth/status", process)
        g("/api/auth/login", {"username": user, "password": password})
        return process

    process = launch()
    [db] = g("/api/databases")
    require(Path(db["database_path"]).resolve() == catalog, "Unexpected catalog")
    g(
        "/api/databases/" + db["id"],
        {
            "remote_image_upload": {
                "enabled": True,
                "image_directory": str(images),
                "placement": "flat",
            }
        },
        "PUT",
    )
    return g, process, launch, "/api/db/" + db["id"] + "/images", images


def rig_fixture(tmp, stack, binary, sky, longitude):
    work = tmp / "capture"
    work.mkdir()
    catalogs = work / "sky"
    subprocess.run([sky, catalogs, "--plan"], cwd=work, check=True)
    c = Api(free_port(), "/api/v1")
    args = [
        "run",
        "--simulate",
        "--regain-mount",
        "ioptron",
        "--mount-simulate",
        f"--site=40,{longitude}",
        "--listen",
        c.address,
        "--data-dir",
        work,
        "--catalogs",
        catalogs,
    ]

    def launch():
        process = stack.enter_context(server(binary, args, work))
        c.ready("/devices", process)
        require(
            process.poll() is None
            and all(d["backend"] == "simulator" for d in c("/report")["devices"]),
            "Expected only simulator drivers",
        )
        until(
            lambda: c("/devices"),
            lambda ds: (
                len(ds) == 5
                and all(d["connection"]["state"] == "connected" for d in ds)
            ),
            "Simulators offline",
        )
        return process

    return c, launch(), launch


def manual(**value):
    return {"source": {"kind": "manual"}, "value": value}


def activate(g, c, longitude):
    g("/plans")
    [status] = g("/rigs/status")
    rid = status["rig"]["id"]
    root = "/catalogs/" + status["catalog_slug"]
    info = g(root + "/rig/plugin")
    issued = g(
        f"/rigs/{rid}/pairing-token",
        {k: info[k] for k in ["coordinator_instance_id", "catalog_id"]},
    )
    c("/director/pair", {"address": g.address, "code": issued["pairing_token"]})
    settings = c("/director")["settings"]
    c("/director/settings", dict(settings, center_seconds=0.2), "PUT")
    profile = g(root + "/rig/profile")["profile"]
    g(
        root + "/rig/profile",
        {
            "expected_revision": profile["revision"],
            "optics": manual(
                sensor_width_px=800,
                sensor_height_px=600,
                pixel_size_um=3.76,
                focal_length_mm=310.2,
                aperture_mm=None,
                rotation={"mode": "fixed", "angle_degrees": 0},
            ),
            "site": manual(
                latitude_degrees=40, longitude_degrees=longitude, elevation_meters=1000
            ),
            "horizon": None,
            "sky_quality": None,
            "limits": manual(
                minimum_altitude_degrees=20,
                maximum_altitude_degrees=90,
                meridian_exclusion={"before_ms": 0, "after_ms": 0},
            ),
        },
        "PUT",
    )
    project, objective = new_id(), new_id()
    g("/projects", {"id": project, "name": "Capture test"})
    path = f"/projects/{project}"
    draft = {"project_id": project, "revision": 0, "updated_at_ms": 0}
    g(
        path + "/framing",
        dict(
            **draft,
            target_name="Test field",
            center={"ra_degrees": 160, "dec_degrees": 77},
            position_angle_degrees=0,
            mosaic={"rows": 1, "columns": 1, "overlap_percent": 0},
            panel_rig_id=rid,
            panel={"width_degrees": 0.5556, "height_degrees": 0.4167},
            shown_rig_ids=[],
            survey_id="dss2_color",
            view_fov_degrees=3,
        ),
        "PUT",
    )
    template = {
        "template_guid": new_id(),
        "template_id": None,
        "name": "L 2",
        "filter_name": "L",
        "gain": 127,
        "offset": 21,
        "bin": 2,
        "readout_mode": 1,
    }
    g(
        path + "/plan",
        dict(
            **draft,
            objectives=[
                {
                    "id": objective,
                    "bandpass_id": "luminance",
                    "purpose": "faint_detail",
                    "goal": {"kind": "frames", "value": 3},
                    "priority": 1,
                }
            ],
            contributions=[
                {
                    "id": new_id(),
                    "objective_id": objective,
                    "rig_id": rid,
                    "template": template,
                    "exposure_seconds": 2,
                    "panel_ids": [],
                    "enabled": True,
                }
            ],
        ),
        "PUT",
    )
    preview = g(path + "/activation/preview", {})
    g(path + "/activation/apply", {"preview_digest": preview["preview_digest"]})
    c("/director/refresh", {})
    plan = c("/director")
    require(plan["plan"], plan.get("no_plan") or "Missing plan")
    [goal] = plan["plan"]["goals"]
    require(goal["wanted"] == 3 and not goal["problem"], "Inactive test goal")
    for name in ("bin", "readout_mode", "gain", "offset"):
        require(goal.get(name) == template[name], f"Wrong plan {name}: {goal}")
    return path + "/plan/progress", goal["id"]


def grade(g, endpoint, records, rejected=None):
    updates = [
        {
            "image_id": r["id"],
            "status": "rejected" if r["id"] == rejected else "accepted",
        }
        for r in records
        if not r["grading_status"]
    ]
    result = g(endpoint + "/grade", {"updates": updates})
    require(result["updated"] == len(updates), "Grade update lost")


def progress(g, path, acquired, accepted, rejected):
    expected = {
        "desired": 3,
        "acquired": acquired,
        "accepted": accepted,
        "rejected": rejected,
    }
    [rig] = g(path)["rigs"]
    [objective] = rig["objectives"]
    require(
        objective["frames"] == rig["total"] == expected,
        f"Wrong objective totals {rig['total']}",
    )
    return expected


def check_frames(c, records, goal_id, images, expected):
    # Guard has already read the FITS header through Seiza. Capture's
    # preview verifies the whole file against its journal before decoding.
    journal = c("/journal?limit=500")
    entries = [entry["record"] for entry in journal]
    uploads = [entry for entry in journal if entry["record"]["kind"] == "frame_uploaded"]
    history = c("/captures")
    require(len(uploads) == expected, "Missing or duplicate Guard receipt")
    shots = [entry for entry in entries if entry["kind"] == "plan_frame"]
    saves = [entry for entry in entries if entry["kind"] == "frame_saved"]
    require(
        len(shots) == len(saves) == len(records) == expected, "Unexpected frame count"
    )
    files = sorted(p.name for p in images.rglob("*.fits"))
    require(files == sorted(Path(s["file"]).name for s in shots), "Upload mismatch")
    frames = []
    for image in records:
        metadata = image["metadata"]
        cid = metadata.get("PGCAPID")
        require(cid, "Missing PGCAPID in Guard. Check the grading patch.")
        [shot] = [s for s in shots if s["capture_id"] == cid]
        [saved] = [s for s in saves if s["frame"]["plan_capture_id"] == cid]
        require(
            shot["goal_id"] == goal_id and saved["file"] == shot["file"],
            "Wrong goal or file",
        )
        received = Path(metadata["FileName"]).resolve(strict=True)
        require(
            received.is_relative_to(images.resolve())
            and received.name == Path(shot["file"]).name,
            "Different file in Guard",
        )
        with received.open("rb") as file:
            require(
                hashlib.file_digest(file, "sha256").hexdigest() == saved["sha256"]
                and received.stat().st_size == saved["bytes"],
                "Transferred bytes changed",
            )
        issued = saved["issued"]
        require(saved["frame"]["capture_id"] == issued, "Wrong exposure ID")
        [upload] = [u for u in uploads if u["record"]["issued"] == issued]
        [row] = [r for r in history if r["record"]["issued"] == issued]
        ack = upload["record"]
        require(
            ack["capture_id"] == cid
            and all(ack[key] == saved[key] for key in ["file", "sha256", "bytes"])
            and all(ack["destination"].get(k) for k in ["catalog", "coordinator", "rig", "profile"])
            and upload["at_ms"] == row["uploaded_at_ms"]
            and upload["at_ms"] == c(f"/captures/{issued}")["uploaded_at_ms"],
            f"Wrong Guard receipt for #{issued}",
        )
        settings = saved["frame"]["settings"]
        require(
            [settings[k] for k in ("bin", "readout_mode", "gain", "offset")]
            == [2, 1, 127, 21]
            and settings["region"]["width"] == 400
            and settings["region"]["height"] == 300,
            f"Camera settings changed on light {issued}: {settings}",
        )
        with c.client.open(
            f"{c.base}/captures/{issued}/preview", timeout=20
        ) as response:
            require(
                response.headers.get_content_type() == "image/jpeg" and response.read(),
                "Capture could not verify its FITS file",
            )
        frames.append(
            {
                "capture_id": cid,
                "command": issued,
                "uploaded_at_ms": upload["at_ms"],
                "settings": settings,
                "image_id": image["id"],
                "grade": ["pending", "accepted", "rejected"][image["grading_status"]],
                "sha256": saved["sha256"],
                "bytes": saved["bytes"],
            }
        )
    for key in ["capture_id", "image_id", "command", "sha256"]:
        require(len({f[key] for f in frames}) == expected, f"Duplicate {key}")
    return sorted(frames, key=lambda f: f["command"])


def stage(state):
    return (state.get("run") or {}).get("stage", {}).get("stage")


def check_pause(c):
    state = until(lambda: c("/director"), lambda s: stage(s) == "paused", "Pause lost")
    require(state["run"]["taken"] == 3, "Paused count changed")
    return state["run"]["started_at_ms"]


def delivered(c, sent):
    def ready():
        state = c("/director")
        return (state["run"] or {}).get("stage"), state["uploads"]

    def done(pair):
        _, queue = pair
        require(not queue["refused"], "Guard refused a FITS file")
        require(queue["sent"] <= sent, "Unexpected extra upload")
        return queue["sent"] == sent and not queue["waiting"]

    until(ready, done, "Plan upload")


class Monitor(BaseHTTPRequestHandler):
    """Read-only safety monitor for the temporary simulator only."""

    def log_message(self, *args):
        pass

    def do_GET(self):
        key = self.path.partition("?")[0].rsplit("/", 1)[-1].lower()
        values = {"interfaceversion": 1, "issafe": True, "connected": True}
        if key not in values:
            self.send_error(404)
            return
        txn = int(parse_qs(urlsplit(self.path).query)["ClientTransactionID"][0])
        data = json.dumps({
            "Value": values[key], "ErrorNumber": 0, "ErrorMessage": "",
            "ClientTransactionID": txn, "ServerTransactionID": 1,
        }).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)


def check_console(c, started):
    require(all(d["backend"] == "simulator" for d in c("/report")["devices"]), "Test rig only")
    original = c("/safety/settings")
    require(not original["sources"], "Expected a new simulator")
    with ThreadingHTTPServer(("127.0.0.1", 0), Monitor) as monitor:
        thread = threading.Thread(target=monitor.serve_forever, daemon=True)
        thread.start()
        try:
            source = {
                "name": "Fixture", "kind": "monitor", "device": 0, "response": "hold",
                "address": f"http://127.0.0.1:{monitor.server_port}",
                "timing": {
                    "poll_seconds": 0.5, "timeout_seconds": 2.0, "attempts": 1,
                    "failed_checks": 1, "unsafe_readings": 1, "safe_readings": 2,
                    "max_age_seconds": 20.0, "hold_seconds": 0.0,
                },
            }
            c("/safety/settings", {"sources": [source], "resume_minutes": 0}, "PUT")
            until(lambda: c("/safety"), lambda s: s["verdict"]["is"] == "safe", "Safety fixture", 15)
            check_pages(c, started)
            require(not c("/director").get("nightly"), "Console left a scheduled start")
        finally:
            c("/safety/settings", original, "PUT")
            monitor.shutdown()
            thread.join()


def check_pages(c, started, recovery=False):
    console = ROOT / "console"
    subprocess.run(
        [
            "node",
            "node_modules/@playwright/test/cli.js",
            "test",
            "guard-plan.spec.ts",
            "--workers=1",
            "--reporter=line",
        ],
        env={
            **os.environ,
            "PSF_TEST_PLAN_URL": c.origin,
            "PSF_TEST_PLAN_STARTED": str(started),
            "PSF_TEST_PLAN_RECOVERY": "1" if recovery else "",
        },
        cwd=console,
        check=True,
    )
    require(check_pause(c) == started, "Console left the paused run")


def check_restart(c, started, browsers):
    require(all(d["backend"] == "simulator" for d in c("/report")["devices"]), "Test rig only")
    read = lambda: c("/recovery", console=True)
    report = until(read, lambda r: r["phase"] != "checking", "Check equipment", 40)
    notes = [*report["notes"], *(n for d in report["devices"] for n in d["notes"])]
    print(f"After restart: {report['phase']} {notes}")
    require(report["phase"] in ("review", "verified"), "Restart could not verify equipment")
    require(not report["actions"], "Unexpected automatic stop")
    require(check_pause(c) == started, "Plan continued during recovery")
    if report["phase"] == "review":
        try:
            c("/director/resume", {})
        except RuntimeError as e:
            require("Review equipment" in str(e), str(e))
        else:
            raise AssertionError("Resumed a plan before checking equipment")
        if browsers:
            check_pages(c, started, recovery=True)
        else:
            c("/recovery/confirm", {k: report[k] for k in ("session", "review")}, console=True)
        checked = until(read, lambda r: r["phase"] != "checking", "Check after review", 40)
        require(checked["phase"] == "verified" and checked["accepted"], f"Review failed: {checked['notes']}")
        require(check_pause(c) == started, "Accepting the rig resumed the plan")
    return {"phase": report["phase"], "changes": notes}



def storage_check(tmp, c, process, restart, frames, guard_images, browsers):
    """Only this fixture's simulated, complete and independently verified plan."""
    root = (tmp / "capture" / "images").resolve(strict=True)
    db = (tmp / "capture" / "journal.sqlite").resolve(strict=True)
    require(root.is_relative_to(tmp) and db.is_relative_to(tmp), "Test storage only")
    require(all(d["backend"] == "simulator" for d in c("/report")["devices"]), "Simulators only")
    shots = [f["command"] for f in frames]
    require(len(shots) == 4, "Expected the four fixture lights")
    files = {r["record"]["issued"]: (root / r["record"]["file"]).resolve(strict=True)
             for r in c("/captures")}
    require(set(shots) == files.keys() and all(p.is_relative_to(root) for p in files.values()), "Test originals only")
    first, second, third, newest = shots

    def copies(action=None, **args):
        return c("/storage", None if action is None else dict(action=action, **args), console=True)

    def denied(text, action, **args):
        try:
            copies(action, **args)
        except RuntimeError as e:
            require(text.lower() in str(e).lower(), str(e))
            return
        raise AssertionError(f"Allowed {action}")

    def sql(query, args=()):
        # The rig has its own private throwaway database. Inject a failed
        # journal commit on either side of the filesystem operation.
        with closing(sqlite3.connect(db, timeout=10)) as connection, connection:
            return connection.execute(query, args).rowcount

    def boot():
        current = restart()
        read = lambda: c("/recovery", console=True)
        report = until(read, lambda r: r["phase"] != "checking", "Equipment still checking", 45)
        if report["phase"] == "review":
            denied("review", "review", after=0)
            c("/recovery/confirm", {k: report[k] for k in ("session", "review")}, console=True)
            report = until(read, lambda r: r["phase"] != "checking", "Confirm equipment", 45)
        require(report["phase"] in ["verified", "ready"], f"Restart blocked {report['phase']}")
        return current

    require(copies()["keep_days"] is None, "Retention must default to Keep all")
    denied("age", "review", after=0)
    denied("listed", "policy", days=1)
    denied("unknown field", "policy", days=7, path="other")
    copies("policy", days=7)
    require(not copies("review", after=0)["entries"], "Fresh uploads offered for removal")
    stop(process)
    # Age the confirmation timestamps, never the system clock or real files.
    require(sql("UPDATE journal SET at_ms=at_ms-? WHERE kind='frame_uploaded'", (10 * 86_400_000,)) == 4,
            "Expected four upload receipts")
    process = boot()
    require(copies()["keep_days"] == 7, "Missing local policy on restart")
    review = copies("review", after=0)
    require([r["issued"] for r in review["entries"]] == shots[:3] and review["review"],
            f"Protected frame or bad verification {review}")
    denied("review again", "remove", review=review["review"], issued=[first, newest])
    require(all(p.is_file() for p in files.values()), "Changed the originals")
    if browsers:
        subprocess.run(
            ["node", "node_modules/@playwright/test/cli.js", "test", "guard-storage.spec.ts",
             "--workers=1", "--reporter=line"],
            env={**os.environ, "PSF_TEST_STORAGE_URL": c.origin, "PSF_TEST_STORAGE_IDS": json.dumps(shots)},
            cwd=ROOT / "console", check=True,
        )
        require(all(p.is_file() for p in files.values()), "Review removed a file")

    ticket = copies("review", after=0)["review"]
    copies("policy", days=0)
    denied("review again", "remove", review=ticket, issued=[first])
    copies("policy", days=7)
    ticket = copies("review", after=0)["review"]
    link = tmp / "extra-link"
    os.link(files[first], link)
    denied("linked", "remove", review=ticket, issued=[first])
    require(files[first].exists() and link.samefile(files[first]), "Removed a linked image")
    link.unlink()
    ticket = copies("review", after=0)["review"]
    with files[first].open("ab") as image:
        image.write(b"damaged")
    denied("changed", "remove", review=ticket, issued=[first])
    damaged = copies("review", after=0)
    require(damaged["entries"][0]["problem"], "Damaged original was offered")
    with files[first].open("r+b") as image:
        image.truncate(frames[0]["bytes"])

    def fail_at(action):
        sql("""CREATE TRIGGER fail_cleanup BEFORE INSERT ON journal
              WHEN NEW.kind='local_copy' AND json_extract(NEW.record,'$.action')='""" + action + """'
              BEGIN SELECT RAISE(ABORT, 'simulated journal fault'); END""")

    fail_at("removing")
    try:
        denied("500", "remove", review=copies("review", after=0)["review"], issued=[first])
    finally:
        sql("DROP TRIGGER fail_cleanup")
    require(files[first].exists() and not copies()["interrupted"], "Uncommitted removal intent")
    print("Kept current, unreviewed, changed and linked files through restart")

    fail_at("removed")
    ticket = copies("review", after=0)["review"]
    try:
        denied("500", "remove", review=ticket, issued=[first, second])
    finally:
        sql("DROP TRIGGER fail_cleanup")
    pending = copies()["interrupted"]
    require(pending["issued"] == first and not files[first].exists(), "Missing interrupted intent")
    stop(process)
    offline = json.loads(subprocess.check_output([
        process.args[0], "recovery", "--data-dir", tmp / "capture", "--json"
    ]))
    point = {k: pending[k] for k in ("issued", "at_ms")}
    require(offline["interrupted_copy"] == point, "Missing cleanup in offline recovery")
    boot()
    require(c("/recovery").get("interrupted_copy") == point, "Missing cleanup in restart report")
    require(copies()["interrupted"] == pending and files[second].exists(), "Cleanup continued on restart")
    denied("check removal", "review", after=0)
    if browsers:
        subprocess.run(
            ["node", "node_modules/@playwright/test/cli.js", "test", "guard-storage.spec.ts",
             "--workers=1", "--reporter=line"],
            env={**os.environ, "PSF_TEST_STORAGE_URL": c.origin, "PSF_TEST_STORAGE_IDS": json.dumps(shots),
                 "PSF_TEST_STORAGE_PENDING": "1"},
            cwd=ROOT / "console", check=True,
        )
    denied("refresh", "recheck", ticket="wrong")
    require(copies("recheck", ticket=pending["ticket"])["outcome"] == "missing", "Expected missing copy")
    require(not c("/recovery").get("interrupted_copy"), "Copy alert still present")
    denied("review again", "remove", review=ticket, issued=[second])

    # Recover a second interrupted operation by restoring the exact original
    # from the independent fixture archive. Seiza must verify it as kept.
    fail_at("removed")
    try:
        denied("500", "remove", review=copies("review", after=0)["review"], issued=[third])
    finally:
        sql("DROP TRIGGER fail_cleanup")
    pending = copies()["interrupted"]
    require(pending["issued"] == third and not files[third].exists(), "Expected one interrupted copy")
    [source] = list(guard_images.rglob(files[third].name))
    with source.open("rb") as original, files[third].open("xb") as recovered:
        shutil.copyfileobj(original, recovered)
    require(copies("recheck", ticket=pending["ticket"])["outcome"] == "kept", "Restored image lost")
    require(not copies()["interrupted"] and files[third].exists(), "Unresolved restored copy")
    ticket = copies("review", after=0)["review"]
    result = copies("remove", review=ticket, issued=[second])
    require(result["removed"] == 1 and result["bytes"] == frames[1]["bytes"], "Wrong result")
    denied("review again", "remove", review=ticket, issued=[third])
    require({r["record"]["issued"] for r in c("/captures")} == {third, newest}, "Wrong History")
    require(not files[second].exists() and files[third].is_file() and files[newest].is_file(), "Wrong files kept")
    require(len(list(guard_images.rglob("*.fits"))) == 4, "Lost a Guard original")
    require(all(c(f"/captures/{i}")["uploaded_at_ms"] for i in shots), "Lost audit receipts")
    print("Interrupted cleanup rechecked. Two local copies remain. All four Guard files retained.")
    return {"confirmed": 4, "local": 2, "rechecked": first, "removed": second}


def check(tmp, stack, guard, capture, sky, browsers=False, storage=False):
    # Local midnight at this synthetic longitude. No dependency on the
    # operator's timezone, the season, an installed catalog or a live rig.
    longitude = round((180.0 - time.time() / 240) % 360 - 180, 4)
    g, gs, restart_guard, endpoint, images = guard_fixture(tmp, stack, guard)
    c, cs, restart_rig = rig_fixture(tmp, stack, capture, sky, longitude)
    path, goal = activate(g, c, longitude)
    def limit(value):
        c("/director/upload-limit", {"kib_per_second": value}, "PUT", console=True)
        require(c("/director")["uploads"].get("limit_kib_s", 0) == value, "Wrong rate")

    require("limit_kib_s" not in c("/director")["uploads"], "Initial upload limit")
    limit(1)
    c("/director/start", {"attended": True})
    pending = until(
        lambda: c("/director")["uploads"],
        lambda queue: queue["waiting"] == 3,
        "Capture stalled behind upload",
    )
    require(pending["sent"] == 0, "Limit ignored")
    limit(0)
    delivered(c, 3)
    progress(g, path, 3, 0, 0)
    first = check_frames(c, g(endpoint), goal, images, 3)
    print("Three lights saved, uploaded and pending")

    c("/director/pause", {})
    started = check_pause(c)
    if storage:
        try:
            c("/storage", {"action": "review", "after": 0}, console=True)
        except RuntimeError as e:
            require("Stop the plan" in str(e), str(e))
        else:
            raise AssertionError("Review allowed while paused")
    if browsers:
        check_console(c, started)
    limit(512)
    change = {"action": "recenter"}
    require(c("/director/action", change)["run"]["action_next"] == change, "Recenter queue")
    [ledger] = (tmp / "capture" / "plans").glob("*.ledger")
    old_files = [ledger, ledger.with_suffix(".json")]
    require(all(f.exists() for f in old_files), "Missing recovery files")
    stop(cs)
    stop(gs)
    gs = restart_guard()
    cs = restart_rig()
    require(check_pause(c) == started, "Different run after restart")
    require(c("/director")["uploads"].get("limit_kib_s") == 512, "Lost rate after restart")
    recovery = check_restart(c, started, browsers)
    limit(0)
    require(c("/director")["run"].get("action_next") == change, "Lost queued recenter")
    require(all(f.exists() for f in old_files), "Paused ledger discarded")
    c("/director/refresh", {})
    require(
        first == check_frames(c, g(endpoint), goal, images, 3),
        "Changed after reconnect",
    )
    progress(g, path, 3, 0, 0)
    print("Same run paused after restarting both servers")

    grade(g, endpoint, g(endpoint), rejected=first[-1]["image_id"])
    partial = progress(g, path, 3, 2, 1)
    c("/director/refresh", {})
    [updated] = c("/director")["plan"]["goals"]
    require(
        updated["id"] == goal and updated["accepted"] == 2 and updated["pending"] == 0,
        "Rejected image still counted as pending",
    )
    c("/director/resume", {})
    delivered(c, 1)
    require("action_next" not in c("/director")["run"], "Recenter still queued")
    progress(g, path, 4, 2, 1)
    grade(g, endpoint, g(endpoint))
    complete = progress(g, path, 4, 3, 1)
    c("/director/refresh", {})
    final = check_frames(c, g(endpoint), goal, images, 4)
    require(
        [f["grade"] for f in final] == ["accepted", "accepted", "rejected", "accepted"],
        "Wrong grades by capture ID",
    )
    require(not any(f.exists() for f in old_files), "Retired grant still on disk")
    print("One replacement saved and accepted. Old ledger released")

    stop(gs)
    restart_guard()
    c("/director/refresh", {})
    after = c("/director")
    require(
        after["plan"] is None
        and after["run"]["taken"] == 4
        and after["link"]["problem"] is None
        and "finished goal" in (after["no_plan"] or ""),
        "Guard did not confirm completion",
    )
    c("/director/stop", {})
    until(
        lambda: c("/director"), lambda s: stage(s) in ["done", "stopped"], "Stop plan"
    )
    delivered(c, 1)
    progress(g, path, 4, 3, 1)
    require(
        final == check_frames(c, g(endpoint), goal, images, 4),
        "Changed after completion",
    )
    copies = storage_check(tmp, c, cs, restart_rig, final, images, browsers) if storage else None
    return {
        "storage": copies,
        "goal": goal,
        "after_grading": partial,
        "after_reconnect": complete,
        "restart": recovery,
        "frames": final,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--guard", type=Path, required=True, help="Path to the patched psf-guard-cli"
    )
    parser.add_argument("--bin", type=Path, default=BIN, help="Capture build directory")
    parser.add_argument("--out", type=Path, help="New JSON file for the results")
    parser.add_argument("--browsers", action="store_true", help="Exercise the paused plan on desktop and phone with Playwright")
    parser.add_argument("--storage", action="store_true", help="Test retention with the temporary simulator files")
    args = parser.parse_args()
    capture = (args.bin / ("psf-capture" + SUFFIX)).resolve(strict=True)
    sky = (args.bin / "examples" / ("polar_sky" + SUFFIX)).resolve(strict=True)
    guard = args.guard.resolve(strict=True)
    (args.bin / ("regain-device" + SUFFIX)).resolve(strict=True)
    versions = [
        subprocess.check_output([binary, "--version"], text=True).strip()
        for binary in [guard, capture]
    ]
    print(*versions, sep=" · ")
    with isolated_folder(args.bin.resolve()) as folder, ExitStack() as stack:
        result = check(folder, stack, guard, capture, sky, args.browsers, args.storage)
    report = dict(
        simulated=True,
        versions=versions,
        system=platform.system(),
        arch=platform.machine(),
        **result,
    )
    if args.out:
        with args.out.open("x", encoding="utf-8") as out:
            json.dump(report, out, indent=2)
            out.write("\n")
    print("Verified 4 unique captures. Accepted 3, rejected 1.")


if __name__ == "__main__":
    main()
