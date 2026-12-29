# /// script
# requires-python = ">=3.11"
# dependencies = ["astropy>=7,<9"]
# ///
"""Check a simulated capture against the journal with an independent FITS reader."""

import hashlib
import json
import math
import os
from pathlib import Path
import subprocess
import tempfile
from uuid import UUID

from astropy.io import fits


def verify(folder: Path) -> None:
    records = json.loads((folder / "records.json").read_text(encoding="utf-8"))
    assert [item["kind"] for item in records] == ["guided", "manual", "unguided", "dark"]
    for item in records:
        kind, frame = item["kind"], item["frame"]
        path = folder / f"{kind}.fits"
        assert hashlib.sha256(path.read_bytes()).hexdigest() == item["sha256"]
        with fits.open(path, memmap=False) as hdus:
            hdus.verify("exception")
            assert len(hdus) == 1
            header, pixels = hdus[0].header, hdus[0].data
            assert pixels.shape == (frame["height"], frame["width"])
            assert pixels.dtype.name == "uint16"
            assert header["IMAGETYP"] == frame["image_type"].upper()
            assert header["EXPTIME"] == frame["exposure_seconds"]
            settings = frame["settings"]
            expected = (2, 1) if kind == "guided" else (1, 0)
            assert (settings["bin"], settings["readout_mode"]) == expected
            assert header["XBINNING"] == header["YBINNING"] == expected[0]
            assert header["READMODE"] == expected[1]
            assert header["XORGSUBF"] == settings["region"]["x"] * settings["bin"]
            assert header["YORGSUBF"] == settings["region"]["y"] * settings["bin"]
            assert header["FILTER"] == frame["filter"] == "R"
            assert header.get("OBJECT") == frame.get("object")
            assert header["SITELAT"] == 55 and header["SITELONG"] == -1.25
            assert header["TELESCOP"] == "Test scope"
            assert header["FOCALLEN"] == 600 and header["APTDIA"] == 100
            assert header["FOCRATIO"] == 6 and header["PGBAND"] == 85
            assert "PGHFR" not in header and "PGCALID" not in header
            if kind == "guided":
                assert str(UUID(header["PGCAPID"])) == frame["plan_capture_id"]
                assert math.isclose(header["PGGRMS"], frame["guide_rms_arcsec"], rel_tol=1e-7)
                assert header["PGGRMS"] >= 0
                assert header["OBJCTRA"] and header["OBJCTDEC"]
            else:
                for key in ("PGCAPID", "PGGRMS", "OBJCTRA", "OBJCTDEC"):
                    assert key not in header, (kind, key)
        print(f"{kind} passed")


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("Run with assertions enabled")
    with tempfile.TemporaryDirectory() as directory:
        subprocess.run(
            ["cargo", "test", "-p", "capture-director", "--locked", "--test", "plan",
             "fits_headers_follow_the_exact_exposure", "--", "--exact"],
            cwd=Path(__file__).resolve().parents[1],
            env={**os.environ, "CAPTURE_FITS_EVIDENCE": directory},
            check=True,
        )
        verify(Path(directory))
