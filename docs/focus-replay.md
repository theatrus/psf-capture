# Focus replay

Run `psf-capture replay-focus <folder>` on a copy of a saved sweep.
The folder needs `run.json` and its FITS or XISF files. No daemon, device
connection or catalog is needed. The command reads one image at a time
and writes JSON to standard output. A missing or damaged frame, an
unfinished run or a reference mismatch returns a nonzero exit code.

## File checks

For each frame with a receipt, replay checks the byte count and SHA-256
before Seiza decodes it. A changed file stops the comparison, even when
the stars still measure the same. Keep the original report with the files.
Dimensions must match across the sweep and agree with any saved summary.

Each output frame has `receipt_verified`. Each sweep counts
`receipts_verified`. Older frames without receipts still replay and show
`false`. These checks cover the data supplied with the report. They do
not establish who produced it.

## Compare

The default tolerances are **2 focuser steps** for fitted position and
**0.05 px** for each median HFR and the final HFR. These allow for
integer motor positions and rounded reference values. To tighten them,
pass `--steps 1 --hfr 0.01`. A point with fewer than two usable stars
must match an unusable reference point. The report lists the fit after
each point and distinguishes outliers from points outside the final window.

For a completed backlash test, replay checks each direction separately.
It verifies the positions and order of the saved point frames and compares
each fitted vertex, HFR and point selection. The JSON download in the
console contains the measured curves. For replay, use the full folder
created with **Save frames** enabled.

Each start frame begins a separate sweep. This keeps paired filter
measurements apart. For reference-filter AF the comparison uses the
position before the shift. A check frame supplies the final HFR if
present. A fit without a check frame uses its predicted minimum.
The comparison replays measurements and fits from the recorded positions.
It cannot diagnose a motor, cancellation, power or USB failure.

## External references

For another program, pass the path to a JSON file with these fields.

| Field | Value |
| --- | --- |
| `version` | `1` |
| `source` | Reference program and version, or a fixture name |
| `star_profile` | Optional Seiza preset `standard` (default), `widefield` or `longfocal` |
| `step`, `side` | Steps per point and points per side (3–10) |
| `seconds` | Exposure per frame, matching `EXPTIME` |
| `expected` | `{"result":"focused","position":5000,"hfr":2.09}` or `{"result":"rejected","reason":"uneven"}` |
| `frames` | Array in recording order, one file per entry |

Example frame

```json
{"file":"5000.fits","position":5000,"temperature_c":5,"purpose":"point","hfr":2.09}
```

A frame can also include a `receipt` object. Set `bytes` to its original
file length and `sha256` to its 64-digit hexadecimal SHA-256 digest.

Use unsigned 16-bit FITS or monolithic XISF images in the same directory, up to 512 MiB
per frame. `FOCPOS`, if present, must agree with `position`. If the image has
`PSFSTAR`, replay checks that it matches the report’s `star_profile`. Reports
from before preset selection use `standard`. A Bayer
pattern in `BAYERPAT` selects the same luminance conversion as live AF.
Use `start`, `point` or `check` as the purpose. Use `null` for an
unusable HFR. Optionally specify `left_out` as `outlier` or `far`.
Rejection reasons are `too_few_points`, `no_fit`, `uneven`, `outside`,
`missing_stars` and `worse`. Omit the reason to check only rejection.

## Reproduce the checks

Choose an unused folder for the fixture. From the repository root run

```sh
cargo run --locked -p capture-focus --example replay_fixture -- focus-fixtures
cargo run --locked -p psf-capture -- replay-focus focus-fixtures/sweep/reference.json
cargo test --locked -p capture-focus
```

CI regenerates the same 27 exposures from a fixed star field and noise
seed. The best position is set by construction. Reference HFRs are
frozen detector measurements, rounded to 0.001 px. The `sparse` field
contains one star. The `uneven` sweep lacks a consistent minimum.
[Reference values](../crates/capture-focus/tests/corpus/references.json)
are independent of the test run.

A separate fit check uses the first [Hocus Focus report](../crates/focus-curve/tests/hocus-focus.json)
and a tolerance of 0.01 steps and 0.001 px. Its original pixels are
unavailable. It verifies the fit only. For real detector comparison,
keep the original approved frames locally and supply the associated
reference measurements, including sparse and failed points. Record the
source version, equipment, tolerances and differences in
[#22](https://github.com/theatrus/psf-capture/issues/22).

## Manage focus files

Open **Setup → Focus → Focus files**. The journal supplies recorded
counts and bytes. New reports include the Seiza detector version,
defocus profile, fit limits, per-frame metadata and write receipts.
Reports from earlier versions can still be replayed.

- **Protect** keeps a sweep across restarts. Choose **Unprotect** to
  make a complete sweep eligible again. Nothing expires automatically.
- Select up to 20 sweeps. **Preview** checks the report against the
  completed run and each image against its journal receipt. Capture
  uses Seiza to open verified files. Missing or changed files, links,
  partial runs and uncertain writes block cleanup.
- Review the listed folders and total bytes. **Cancel** leaves every
  file in place. **Remove frames** permanently removes just the listed
  sweeps' verified frames. Keep a separate copy for replay. Reports,
  journal receipts, manual images and lights stay in place.
- A locked file stops cleanup. Close the reader, refresh and preview
  the remaining files. **Check files** after an interrupted journal
  update means the last removal could not be confirmed. Inspect the
  folder before relying on the count. Capture leaves the run blocked.

The read-only API is `GET /api/v1/autofocus/files`. Use the page's
`before` cursor for older records. Configure users can POST `protect`,
`preview` and `remove` to the same route. Use journal run IDs for
selection. Removal requires the preview's one-use token. A change in
protection, another preview, restart or five minutes invalidates it.
The MCP tools are `list_focus_files` and `manage_focus_files`.
