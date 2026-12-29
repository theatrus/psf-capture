# Night tests

From the repository, run one of these commands with Python 3.9+ and Rust.

```sh
python tools/check_nights.py --short
python tools/check_nights.py --seed 38777
```

The short run covers one simulated day and six saved lights. Workspace
CI runs it on each OS. The full exercise covers three days and 216 lights.
It uses an isolated process with a test clock, on-disk journal, simulated
equipment, real FITS writes, loopback HTTP and the Director core and ledger.
The clock moves to the next observing window once the previous one is
settled. UTC deadlines, scheduling, frame timestamps and the journal
advance together. Command, network and storage timeouts run at normal
speed. No system clock, physical equipment or production data is touched.

Each night has six two-hour windows. The seed shuffles the faults within
each night. A camera can finish an exposure while the planner restarts.
In that case the recovered receipt must count exactly once. At dawn the
coordinator goes offline. Each night must still park, stop tracking, release
all device claims and finish one workload after reconnecting.

## Evidence

The script prints a new folder in `target`. Keep `night.json`, `test.log`,
the commit and platform with a failure report. Replay the seed with the
same duration. The seed fixes the order of faults. UUIDs, real I/O timings
and timestamps within a window can vary. The JSON contains the seed,
injections and recovery snapshots, journal, hardware state, safety poll
count, mock service status, operation events, capture receipts, handoffs
and upload sizes. The test compares each saved FITS file byte for byte
with its upload before deleting temporary data. CI retains available
simulator evidence for seven days after a failure.

The [night harness](../crates/capture-director/tests/night.rs) restarts
the planner and run manager with the owners alive. A separate
[daemon test](../crates/psf-capture/tests/daemon.rs) kills the simulator
process mid-exposure and checks manual recovery against its persisted
journal.

## Design coverage

The table follows the [design fault table](design/psf-capture.md#fault-tolerance).
Test names are searchable with `cargo test --workspace --locked NAME`.
The six injected faults run in every night. Other rows use targeted cases
to reach states that require a different driver, clock or process.

| Fault | Test or injection | Checked result and remaining limits |
| --- | --- | --- |
| Worker hangs or dies | `a_worker_that_hangs_is_ended_and_one_that_cannot_start_says_so` | Worker deadline and replacement. Windows driver hosts are [#13](https://github.com/theatrus/psf-capture/issues/13). |
| Device disconnect | Disconnect | No light through a lost mount. Reconnect and resume. |
| Exposure stalls | `a_stalled_exposure_stops_without_cancelling_the_next_frame` | The camera interrupt expires for this frame alone. A noncooperative SDK needs process isolation. |
| Short or corrupt frame | `a_frame_of_the_wrong_size_fails`, `partial_frames_are_preserved_and_never_counted` | Reject malformed data and keep partial writes out of counts. |
| Daemon crash | Restart, `a_crash_during_a_light_keeps_only_saved_frames_until_manual_resume` | Reopen the ledger. Count a published frame once. Keep an interrupted local sequence paused. |
| Reboot or power loss | `a_pulled_cable_is_survived_and_a_lost_position_noticed`, `rehearsal_never_parks_blind_after_losing_position` | Detect lost pointing and refuse blind motion. Physical power cycling remains an [attended check](https://github.com/theatrus/psf-capture/issues/32). |
| PSF Guard offline | Network, `offline_native` | Honor cached work, defer check-in and transfer each saved light. |
| Save failure | `retry_after_manual_changes_keeps_the_original_pixels_and_receipt`, `a_new_preview_invalidates_the_previous_retry` | Preserve the original exposure through equipment changes. A second request, stale ID or different camera cannot publish it again. |
| Full or slow disk | Disk, `a_late_local_save_counts_once_across_pause_and_restart` | Hold the next frame through a stalled write and reconcile once. |
| Solve failure | Solve | Take no light until the next successful solve. |
| Star or guide camera loss | `guide_loss_exhaustion_pauses_without_saving_an_interrupted_light` | Bound retries and retain evidence. |
| Poor focus curve | `a_run_that_fails_puts_the_focuser_back`, `focus_failure` | Restore the focuser. Save no plan light. |
| Tracking stops or pointing drifts | `it_does_not_take_lights_once_the_mount_stands_still`, `solved_lights_detect_drift_even_when_the_mount_has_not_moved` | Gate lights and compare solved positions. |
| Suspect mount position | `a_mount_that_is_lost_is_not_corrected` | Refuse a correction based on untrusted coordinates. |
| Mount process loss | `the_tracking_ends_when_no_daemon_comes_back` | An independent watchdog stops tracking on a simulated controller. |
| Flip failure | `flip_failure` | No new light when the pier side fails to change. Park. |
| Wrong clock | `a_clock_discrepancy_blocks_plans_until_rechecked` | Compare the PSF Guard status receipt against request and reply times. A discrepancy beyond 30 seconds blocks managed acquisition until a valid response. An unpaired rig has no coordinator time source. |
| Weather or obscured sky | Storm, `cloud_holds_park_and_retry_the_same_filter_without_counting_probes` | Interrupt, park and resume from fresh evidence. |
| Console disconnect | `the_event_stream_starts_with_a_snapshot_and_resumes` | The rig owns the work through reconnects. |

Use the [Director host matrix](director-matrix.md) to compare the 13
coordinator scenarios separately. Simulated results cannot establish a
physical clearance, driver-specific recovery or a server-side grade.
