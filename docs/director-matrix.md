# Director host checks

Run `python tools/check_director.py` from the repository. Use Python 3.9+
and the workspace Rust toolchain. Each case starts an isolated rig, the
pinned Director core, a local PSF Guard test service and temporary storage.
The Rust tests also run in workspace CI. No credentials or attached devices
are needed.

The [plugin matrix](https://github.com/theatrus/psf-guard-director-nina-plugin/blob/67f37668f5a4e852fc6a0127082635e5e51ffcca/tools/run-simulator-matrix.ps1)
and [host checks](https://github.com/theatrus/psf-guard-director-nina-plugin/blob/67f37668f5a4e852fc6a0127082635e5e51ffcca/tools/SimulatorProbe/SimulatorSequence.cs)
define these scenarios. [Capture's tests](../crates/capture-director/tests/host.rs)
use the same case names. They exercise Capture's planner, camera owner,
safety monitor, journal and upload queue. The plugin, Windows ASCOM stack
and production PSF Guard service are outside this comparison.

| Case | Required outcome |
| --- | --- |
| offline-native | Save two first-goal lights and one second-goal light offline. Park at dawn. After restart, send all three and release once. |
| unsafe-park | Abort the light and park. Count only the replacement after safe readings return. |
| unsafe-stop | Abort without parking. Count one replacement. |
| enclosure | A closing shutter interrupts the light. Wait for open before retrying. |
| horizon-change | Rewrite the horizon during centering offline. Preserve its timestamp. Abort, park and release. |
| site-change | Change latitude in the same outage. Stop before saving. Park and release. |
| meridian-change | Change flip timing in the same outage. Stop before saving. Park and release. |
| moon-wait | Take the eligible second goal. Park while the Moon excludes the first. |
| priority-refresh | Finish the current exposure, switch to the promoted goal, then return to the first. |
| deferred-checkin | Withhold check-ins. Replay after restart and confirm another restart duplicates nothing. |
| center-failure | Fail the plate solve. Save and upload no light. |
| focus-failure | Remove focus stars. Save and upload no light. |
| flip-failure | Hold the pier side fixed. Park without saving a light. |

## Inspect a failure

The command prints a fresh `target/director-*` directory. Keep the failed
case's JSON and console output with the commit hash. The JSON includes the
simulated journal, operations, coordinator events, workload handoff, upload
names and sizes, final plan and mount state. The plan can be absent after a
restart. Compare `plan_frame.capture_id` with saved attempt IDs and match
each filename to one upload. The script checks these joins and counts.
Reproduce one case with `cargo test --locked -p capture-director --test host horizon_change`.
Set `PSF_MATRIX_OUT` to a new directory to keep that case's evidence.

For a real service, follow [the attended checks](https://github.com/theatrus/psf-capture/issues/32).
Verify the server grades each accepted file and changes the expected
goal count. A successful upload alone cannot establish either outcome.

## Test a Guard server

At the patch's version, the [Guard planner](https://github.com/theatrus/psf-guard/blob/c6259517469a74be75f67a84f6141b2e4f74d030/crates/director/planner/src/program.rs#L1372)
subtracts accepted lights from all reported saves. A rejected light can
therefore keep a goal pending. Capture waits for Guard to request work.

The [grading patch](../integrations/psf-guard-grading.patch) is for Guard
`c6259517469a74be75f67a84f6141b2e4f74d030`. It works independently of
the Live dashboard patch. It keeps the single valid `PGCAPID` that
Seiza reads at import. Guard removes a rejection from pending credit
only when the catalog entry and acknowledged save agree on the capture,
rig and goal. Ambiguous IDs, missing receipts and old imports without the
ID stay pending. Rejection never restores the attempt budget.

In a clean checkout of that Guard version, apply the patch **before import**.
Build the Guard CLI with its normal dependencies.

```sh
git apply --check /path/to/psf-capture/integrations/psf-guard-grading.patch
git apply /path/to/psf-capture/integrations/psf-guard-grading.patch
cargo test --locked -p psf-stacking -p psf-guard-import -p psf-guard-director --lib director_capture
cargo build --locked --bin psf-guard-cli
```

Back in Capture, build the [console and daemon](../README.md). With
Python 3.11 or later, run the test when the rig computer is idle.

```sh
cargo build --locked -p psf-capture -p capture-driver-regain --bins
cargo build --locked -p psf-capture --example polar_sky
python tools/check_guard_plan.py --guard /path/to/psf-guard-cli --out target/guard-plan.json
```

Add `--storage` to exercise [local copy retention](recovery.md#local-copies).
The fixture ages its own four receipts and injects failed commits on either
side of removal. It checks the offline recovery record, reopens Capture,
restores an original from Guard, and verifies that the two remaining local
files and all four Guard originals are intact. The host clock stays unchanged.

Add `--browsers` with the console's Playwright dependencies and browsers
installed. Desktop and phone checks queue Skip target, reload the console,
cancel Skip, queue Recenter and remove it. They set a 512 KiB/s rate and
clear it. Each leaves the original run paused.
The Plan row must show the requested 2×2 binning, mode 1, gain 127 and
offset 21. The test compares these values and the 400×300 region with the
saved records for all uploads, including the replacement after restart.
A temporary Alpaca safety monitor lets each browser schedule, suspend,
resume and cancel future starts. The test verifies the next dusk, checks
that the two controls line up and leaves the current plan paused. The
fixture restores the original monitoring settings before restarting.

Use a new output file each time. The command starts two loopback servers
with a disposable account, catalog, registry and synthetic sky. It uses a
simulated iOptron worker and Capture's camera, wheel and focuser simulators.
It never asks for a personal Guard address or access token.

1. Start a three-light objective at 1 KiB/s. Verify that all three lights
   reach the queue before the first upload completes. Clear the limit and
   check all three deliveries.
2. Pause, set 512 KiB/s, queue Recenter, restart both processes and verify
   the same paused run, rate, queued action, ledger and files. Clear the limit.
3. Grade two lights accepted and one rejected in Guard. Refresh Capture,
   resume, check that the action ran and accept one replacement. Verify that Capture removed the
   previous assignment and its ledger after handing the work back.
4. Restart Guard again. Confirm four unique files, three accepted, one
   rejected and no more work. Check each file's byte count, digest,
   imported FITS ID, grade, goal, exposure and journal record.

The JSON report records the builds, platform, counts and per-frame
evidence. This exercises real server software with manual grade choices
on simulated data. [Field checks](https://github.com/theatrus/psf-capture/issues/32)
still require an attended rig.
