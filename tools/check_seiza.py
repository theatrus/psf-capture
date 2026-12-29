"""Check Capture's Seiza packages against the locked PSF Guard revision."""

import argparse
import os
from pathlib import Path
import re
import subprocess
import sys
import tomllib

ROOT = Path(__file__).resolve().parents[1]
REQUIRED = {
    "seiza", "seiza-stars", "seiza-stretch", "seiza-fits", "seiza-image-io", "seiza-xisf",
}


def guard_revision(packages):
    sources = [p.get("source", "") for p in packages if p["name"] == "psf-guard-director-core"]
    if len(sources) != 1:
        raise ValueError("Expected exactly one locked psf-guard-director-core")
    match = re.fullmatch(
        r"git\+https://github\.com/theatrus/psf-guard\?rev=([0-9a-f]{40})#\1", sources[0]
    )
    if not match:
        raise ValueError("Pin the Guard dependency to its full commit and update Cargo.lock")
    return match[1]


def guard_packages(revision, repo=None):
    cargo = Path(os.environ.get("CARGO_HOME") or Path.home() / ".cargo")
    checkouts = cargo / "git" / "checkouts"
    candidates = [repo] if repo else checkouts.glob(f"psf-guard-*/{revision[:7]}*")
    for path in candidates:
        # Compare the committed lock even if a developer has edited the checkout.
        result = subprocess.run(
            ["git", "--no-replace-objects", "-C", path, "show", f"{revision}:Cargo.lock"],
            capture_output=True,
        )
        if result.returncode == 0:
            return tomllib.loads(result.stdout.decode())["package"]
    raise ValueError(f"Missing Cargo.lock at Guard {revision}. Run cargo fetch --locked or use --guard.")


def differences(capture, guard):
    # Guard also uses Seiza crates for processing that Capture doesn't need.
    names = REQUIRED | {p["name"] for p in capture if p["name"].startswith("seiza-")}
    for name in sorted(names):
        pair = []
        for project, packages in (("Capture", capture), ("Guard", guard)):
            found = [p for p in packages if p["name"] == name]
            if not found:
                yield f"{name} missing from {project}"
            elif len(found) > 1:
                versions = ", ".join(p["version"] for p in found)
                yield f"{name} duplicated in {project} ({versions})"
            else:
                pair.append(found[0])
        if len(pair) == 2:
            for key in ("version", "source", "checksum"):
                left, right = (p.get(key, "(none)") for p in pair)
                if left != right:
                    yield f"{name} {key} differs. Capture {left}, Guard {right}"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--guard", type=Path, help="Local PSF Guard Git repository")
    args = parser.parse_args()
    try:
        with (ROOT / "Cargo.lock").open("rb") as lock:
            capture = tomllib.load(lock)["package"]
        revision = guard_revision(capture)
        errors = list(differences(capture, guard_packages(revision, args.guard)))
    except (OSError, ValueError, KeyError) as error:
        sys.exit(str(error))
    if errors:
        sys.exit("\n".join(errors))
    print(f"Seiza packages match PSF Guard {revision[:10]}")


if __name__ == "__main__":
    main()
