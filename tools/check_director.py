"""Run the simulated Director matrix. Retain only synthetic test evidence."""

import json
import os
from pathlib import Path
import subprocess
import sys
from tempfile import mkdtemp

ROOT = Path(__file__).resolve().parents[1]
GOALS = {
    "offline-native": ["first", "first", "second"],
    "unsafe-park": ["first"],
    "unsafe-stop": ["first"],
    "enclosure": ["first"],
    "horizon-change": [],
    "site-change": [],
    "meridian-change": [],
    "moon-wait": ["second"],
    "priority-refresh": ["first", "second", "first"],
    "deferred-checkin": ["first", "first", "second"],
    "center-failure": [],
    "focus-failure": [],
    "flip-failure": [],
}
PARKED = {
    "offline-native", "horizon-change", "site-change",
    "meridian-change", "moon-wait", "flip-failure",
}


def compare(folder, case, goals):
    data = json.loads((folder / f"{case}.json").read_text(encoding="utf8"))
    if data["case"] != case or data["passed"] is not True:
        raise ValueError("test failed")
    frames = [j for j in data["journal"] if j["kind"] == "plan_frame"]
    receipts = [
        (attempt["goal_id"], attempt["capture_id"])
        for event in data["events"]
        if (attempt := event.get("attempt"))
        and attempt["evidence"]["state"] == "saved"
    ]
    if [frame["goal_id"] for frame in frames] != goals:
        raise ValueError("wrong goal order")
    expected = [(frame["goal_id"], frame["capture_id"]) for frame in frames]
    if len({cid for _, cid in expected}) != len(goals) or sorted(receipts) != sorted(expected):
        raise ValueError("missing, duplicated or mismatched receipts")
    files = [Path(frame["file"]).name for frame in frames]
    sent = [image["file"] for image in data["uploads"] if image["bytes"] > 0]
    if sorted(files) != sorted(sent) or len(data["uploads"]) != len(files):
        raise ValueError("missing, duplicated or empty uploads")
    mount = data["mount"]
    if case in PARKED and (not mount["parked"] or mount["slewing"] or mount["tracking"]):
        raise ValueError("mount did not finish parked")


def main():
    target = ROOT / "target"
    target.mkdir(exist_ok=True)
    folder = Path(mkdtemp(prefix="director-", dir=target))
    print(f"Evidence in {folder}", flush=True)
    result = subprocess.run(
        ["cargo", "test", "--locked", "-p", "capture-director", "--test", "host"],
        env={**os.environ, "PSF_MATRIX_OUT": str(folder)},
        cwd=ROOT,
        check=False,
    )
    failed = False
    for case, goals in GOALS.items():
        try:
            compare(folder, case, goals)
        except (KeyError, OSError, TypeError, ValueError) as error:
            print(f"FAIL {case} — {error}", file=sys.stderr)
            failed = True
    if failed or result.returncode:
        return 1
    print(f"{len(GOALS)} cases matched. {sum(map(len, GOALS.values()))} frames reconciled.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
