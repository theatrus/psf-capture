# Autofocus replay corpus

Saved autofocus runs that must replay to their recorded result: the
same best position, HFR, rejected points and outcome. CI replays
every case here (`cargo test -p capture-focus --test replay`, part of
`cargo test --workspace`).

## What is committed, and what is not

Each `*.json` here is a run report (`run.json`, format version 1) with
`file: null` frames: no FITS files are committed. The cases are
**simulated, not from a rig** — their points come from the defocus
model the simulator uses, and their curves, left-out labels and
stages are computed with the production fit (`focus-curve`) and the
sweep's gates, by the generator in `../replay.rs`. Regenerate with:

```sh
UPDATE_CORPUS=1 cargo test -p capture-focus --test replay update_corpus
```

Do not hand-edit curve values in these files: change the case in
`../replay.rs` and regenerate. Real reports carry up to 100 named
stars per frame; these omit that list (replay compares the summary).

Frame re-measurement is covered separately, without committing
frames: `simulated.rs` runs the sweep on the simulated rig into a
temporary folder and replays the saved run, files and all.

## Cases

| Case | What it proves |
|---|---|
| `focused` | A symmetric sweep focuses; defocused ends 2.8× in-focus HFR. |
| `tilted-focused` | Leaning arms (different defocus rates) fit and focus. |
| `far-points` | A sweep that began far away: points outside the side window are left out as `far`, the rest focus. |
| `sparse-focused` | Few stars per frame, one one-star point and one starless point among seven usable ones. |
| `bad-point` | One clouded frame (few stars, wide spread): it counts for less but is not labelled — production never marks outliers, `Rules::new` allows none. |
| `poor-curve` | A curve was fitted but R² fails the 0.7 gate: recorded as failed, uneven. |
| `flat-failed` | A flat sweep never turns: the walk gives up (no minimum) and no curve exists. |
| `no-stars-failed` | A starless walk gives up. Operational failure: the fit does not judge it. |

## Adding a real run

No real-rig run is in the corpus yet — none was approved for
publication when this landed, and a run folder is large (10 frames
from a 26-megapixel camera are about 0.5 GB, and FITS headers name
the rig, camera and times). To add one:

1. Get the rig owner's approval to publish that folder.
2. Copy the run folder (its `run.json` and frame files) to a subfolder
   here, e.g. `2027-01-03-example-rig/`.
3. Run the tool on it (below), and add its expectations to
   `../replay.rs` so CI checks the outcome, not only that it replays.

Until then the tool is exercised on real-shaped folders by the
simulated-rig tests.

## Running the tool

```sh
cargo run -p capture-focus --bin replay_autofocus -- <run-folder>...
cargo run -p capture-focus --bin replay_autofocus -- crates/capture-focus/tests/corpus
```

Each argument may be a run folder, a folder of run folders, a corpus
folder, or a report JSON file. Exit status is 0 when every case
replays to its reference, 1 on any mismatch or unreadable case, 2 on
usage errors. `--fit-only` skips re-measuring frame files and replays
the recorded measurements.

## What replay checks

- **Frames** (when files are present): re-measured with the
  defocused-star settings autofocus uses and the Bayer pattern from
  the `BAYERPAT` header; `FOCPOS` must match the report's position;
  star counts are exact, HFR median/spread to 0.0001 px (the same
  detector on the same bytes is exact; the slack is for float dust).
  A listed file that is missing is a mismatch; `file: null` is not.
- **Points**: the last sweep's point frames must line up with
  `run.points` (count, positions, HFR), with the sweep's own gate —
  an HFR from fewer than 2 stars is no HFR.
- **Fit and rejection**: refit with the sweep's rule (more than four
  usable points, `Rules::new(step)`); curve position/HFR/R² within
  the tolerances below; `position_error` and `stability` within
  0.01 + 2%; every point's `left_out` label. The drawn curve line is
  derived from the curve and the used points, so it is not compared.
- **Stage gates**, where the stage is a fit outcome: focused needs a
  curve with R² ≥ 0.7 and its vertex among the measured points, the
  focuser within half a step of the commanded (rounded) vertex (it
  may stop short), and a usable check frame no more than 15% worse
  than the start frame; failed-for-a-fit-reason needs the replay to
  fail the same gate. Operational failures (starless walk, failed
  move) and cancelled/stopped runs are not judged by the fit — their
  curve is still compared, and their frames are only lined up on the
  prefix already collected. An offset **Apply** run instead ends at
  its reference sweep's actual position plus the filter's steps,
  which replay checks exactly. `FOCPOS` is only checked when the
  header has one (it is written only when the focuser was steady).

Filter-offset runs keep only their last sweep in `run.points` while
`frames` holds every sweep; replay lines up only the last sweep
(from its `start` frame), which is the one the recorded curve came
from.

## Tolerances

Defaults are for replaying a report with the code that wrote it — the
fit is deterministic, so the slack is float round-trip noise, and a
drift means the fit or the detector changed. Loosen them on the
command line (`--position-tolerance`, `--hfr-tolerance`,
`--r2-tolerance`) to compare across solver versions; the Hocus Focus
comparison in `focus-curve` agreed to 0.002 of a step, which suggests
0.2 steps at step 100 for cross-checks against its reports.

| Quantity | Default |
|---|---|
| Best-focus position | 0.01 steps |
| Curve HFR | 0.01 px |
| Curve R² | 0.0001 |
| Position error, stability | 0.01 + 2% of recorded |
| Focused position vs rounded curve vertex | half a step + position tolerance (offset Apply: exact) |
| Re-measured HFR median/spread | 0.0001 px |
| Star and saturated counts | exact |
