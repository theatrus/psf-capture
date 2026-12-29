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
