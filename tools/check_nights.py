"""Exercise three accelerated days and retain a replayable fault trace."""

import argparse
import json
import os
from pathlib import Path
import subprocess
from tempfile import mkdtemp


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--seed", type=int, default=38777)
    parser.add_argument("--short", action="store_true", help="one day, six lights")
    options = parser.parse_args()
    if not 0 <= options.seed < 2**64:
        parser.error("Use an unsigned 64-bit seed")
    root = Path(__file__).resolve().parents[1]
    target = root / "target"
    target.mkdir(exist_ok=True)
    folder = Path(mkdtemp(prefix=f"nights-{options.seed}-", dir=target))
    print(f"Evidence in {folder}", flush=True)
    env = {**os.environ, "PSF_NIGHT_OUT": str(folder), "PSF_NIGHT_SEED": str(options.seed)}
    env.pop("PSF_SOAK", None)
    days = 1 if options.short else 3
    count = 6 if options.short else 216
    if not options.short:
        env["PSF_SOAK"] = "1"
    with (folder / "test.log").open("w", encoding="utf8") as log:
        command = ["cargo", "test", "--locked", "-p", "capture-director",
                   "--test", "night", "--", "--nocapture"]
        process = subprocess.Popen(command, cwd=root, env=env, stdout=subprocess.PIPE,
                                   stderr=subprocess.STDOUT, text=True, encoding="utf8",
                                   errors="replace")
        for line in process.stdout:
            print(line, end="", flush=True)
            log.write(line)
        if process.wait():
            return 1
    data = json.loads((folder / "night.json").read_text(encoding="utf8"))
    if not all((
        data["passed"],
        data["seed"] == options.seed,
        data["elapsed_ms"] >= days * 86_400_000,
        data["weather"] > 0,
        data["handoff"].count("released") == days,
        len(data["uploads"]) == count,
        len([x for x in data["trace"] if x["event"].startswith("Recover ")]) == 6 * days,
        all(d["held_by"] is None and d["running"] is None for d in data["devices"]),
    )):
        raise SystemExit("Incomplete simulated night. Inspect night.json.")
    handoffs = "handoff" if days == 1 else "handoffs"
    print(f"{days * 24} simulated hours. {count} lights. {days} parked {handoffs}.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
