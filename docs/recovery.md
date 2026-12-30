# Restart checks

Use the same data folder after a daemon crash, reboot or power cut. Start
Capture or use [the installed service](../README.md#start-with-the-computer).
Leave the journal and image folders in place. If the rig lost power,
check clearance and verify the mount reference before moving anything.

## Missing disk

An installed job checks the journal identity before opening the log or
starting any driver. A missing drive, unreadable journal or different rig
stops that launch. A normal manual launch can create a new rig.

1. Reconnect the original disk. Verify its drive letter or mount point.
2. Run `psf-capture service check --data-dir PATH`. Omit the folder for
   the default rig. This reads the installed job and SQLite journal.
3. After **Journal matched**, run `psf-capture service start` if needed.
   Open **Run** and review the equipment.

For an old installation without a journal binding, check the folder with
`psf-capture recovery --data-dir PATH` first. Reinstall with the original
options when the rig is idle. Keep the original database, including its
write-ahead log. A restored copy of the same database keeps its identity.
The check cannot tell whether that copy has the newest frames.

## Run

| Run shows | Action |
| --- | --- |
| **Checking rig** | Wait for two fresh readings. Stop remains available. |
| **Recovery blocked** | Choose **Review**. Reconnect or stop the named device, verify the mount, switch off the lamp or check Safety. Choose **Recheck**. |
| **Review equipment** | Compare **Previous** with **Checked**. Select a device to correct it, then **Recheck**. Choose **Use current** only after verifying the new readings. |
| **Rig checked** | Inspect **Last frame** and **Next**. Choose **Resume** or **Step** for a paused run. |

**Last seen** is the last saved sample. The gap includes any time between
that sample and the crash. **Last event** links to the final journal write
if one followed the sample. **Latest time** appears when an earlier write
after the sample has a later timestamp. Correct the clock if needed, then
choose **Recheck**. The console uses local time. Select an interrupted
command to see its journal entry. Expand **matched** to inspect the other
devices. **Rig check** opens the live equipment report.

Capture compares computer uptime with the time between samples. This
estimates what restarted. It cannot tell which devices lost power.

| Restart details | What to check |
| --- | --- |
| **Capture restart** | Both clocks agree with the computer staying up. Check the recovered frame and device readings. |
| **Reboot likely** | The new boot fits inside the gap. Verify the mount reference and equipment before accepting an interrupted session. |
| **Clock mismatch** | The dates and uptime disagree. Check the computer clock and the data folder. **Recheck** after correction. |

An old record or unavailable uptime leaves the estimate blank. The
read-only `psf-capture recovery --data-dir PATH` command compares a
pending review with the latest sample in the file. It ignores the
computer running the command. Online recovery keeps the comparison made
at startup, even after a recheck.

**Next** in the review shows the frame due when Capture reopened the
sequence. Check the target, frame number, type, requested filter and
duration. **Auto** means Capture will measure the duration again. **Queued**
lists work still pending for a light. A dark or flat leaves it pending.
**Recovered plan** uses Guard's saved count and queued work. **Plan at
checkpoint** can show an earlier exposure. Guard chooses its next frame
when the plan continues. Open the run for live progress.

**Use current** checks the devices again. A changed result requires another
review. Only a Configure session in the rig console can accept it. The
decision expires after two minutes and works once. Recheck to renew it.
Closing the tab, signing out and restarting Capture leave the hold in place.

## Tray shortcut

The optional `psf-capture-tray` opens **Run** in the default browser.
Start it in the observer's desktop session on Windows or macOS, or on
Linux with a running StatusNotifierItem host such as Plasma. The
[indicator](https://docs.rs/tray-icon/0.27.0/tray_icon/) uses a D-Bus
menu on Linux. A headless service needs no desktop dependencies.

```sh
cargo build --release --locked -p psf-capture-tray
psf-capture-tray --port 7340
```

Use the local console port. The default is 7340. **Check now** refreshes
the menu between five-second polls. **Quit tray** removes the indicator.
To start it at sign-in, add the executable to your desktop's login items.
Leave the service in charge of running Capture.

- **Pausing** means a pause is pending. **Partly paused** means another
  run is still active, waiting or finishing. Check **Run** before intervening.
- **Before restart** shows the previous sample in local time while checks
  or review are pending. **Checkpoint** is the current session's last
  recorded sample. **Offline** retains the last known time in memory
  and drops the run counts. The menu never approves a restart.
- The indicator only reads `GET /api/v1/activity` on 127.0.0.1. It uses no
  credentials and follows no redirects. **Sign in** means open the browser
  to see the rig. The tray cannot use the browser's session. An older
  daemon without this route shows **Status unavailable**.
- For a one-time check, run `psf-capture-tray --check` in a terminal
  (redirect stdout on Windows). The command exits nonzero without
  a reading. Use [rig alerts](alerts.md) for unattended notifications.

## What continues

- A local sequence returns paused with its tracking requirement. Only
  contiguous verified frame receipts advance the count. An unfinished
  exposure stays next. An interrupted write can count if Capture recovers
  the completed file and its receipt. Check a doubtful file in
  **Run → History → Check file**.
- A paused plan stays paused. An active Guard plan can continue after its
  one-minute delay if **Resume after restart** is enabled and all checks
  pass. A failed check or a review pauses it. Stop the plan before servicing
  the rig. The [night and restart limits](design/psf-capture.md) still apply.
- Interrupted autofocus, centering, polar alignment, surveys and flip
  rehearsals require review, even between commands. Select the interruption
  to see its journal entry. Verify focus against the starting position and
  check the mount reference and pier side before choosing **Use current**.
  Restart the task explicitly if still needed. Capture never moves back to
  the previous focus position on its own during recovery.
- A guiding interruption alone can pass the equipment checks. A managed
  session that needs guiding must acquire a star and settle again. Check
  any unconfirmed pulse or suspect mount position first.
- Safety, automation holds and mount limits apply independently. Reservations,
  overrides and temporary rule pauses expire. An accepted restart does
  not authorize a roof opening or clear a lost mount position.

## Mount reference

For ASCOM, Alpaca or INDI, follow **Run → Verify position** after losing
a connection or restarting with the mount in use. Stop tracking and
[verify the reference](mount-drivers.md#verify-position) on the rig.
Three fresh stopped readings and confirmation clear the position hold.
**Recheck** then compares the other devices. **Use current** alone
cannot unlock the mount. For a native mount, check [Regain's position
record](mount-drivers.md#mount-memory). A new controller address or a
missing file can require a fresh reference.

A [partial site or clock update](mount-drivers.md#site-and-clock)
can hold the mount independently. Capture compares the host clock
with the saved sample, later journal times and any unresolved restart
before applying these settings. If a recent sample conflicts with
computer uptime, the native mount cannot take the host clock on that
launch. Correct the clock and restart Capture to retry setup.

## What Capture may do

Automatic recovery requires a recent checkpoint on the same setup with a
plausible clock. A likely reboot during an interruption, a gap over
15 minutes, a second interrupted recovery,
unconfirmed commands, incomplete evidence or a settings change can require
review. Correct a clock that runs behind the saved time. A fresh equipment
reading may be at most five seconds old. A roof reading may be at most
30 seconds old. A clock mismatch suppresses automatic cooling restoration
and restart commands. A likely reboot with a consistent clock still
allows the limited protective actions below.

- For a matching interrupted operation, Capture may try once to stop a
  busy camera, slew, home search, focus move or rotation. It can switch
  off an interrupted lamp or a matching lit panel held for automatic flats.
  It checks again after the attempt. A lost reply needs review. A busy
  device blocks acceptance. Recheck only reads equipment.
- Capture compares gain, offset, cooling target, sensor temperature,
  tracking, park, position trust, pointing, focus, angle, filter, cover,
  light and outputs. It flags changes over 5 °C in sensor temperature or
  0.25° in pointing components or rotator angle. These are review thresholds.
  A run can require tighter limits.
- Regain restores gain and offset for a matching model and serial. Older
  preferences without a serial are ignored. To restore cooling it also
  needs a recent matching checkpoint, target and identity, with no pending
  recovery or later cooling or power command. A clean setup switch may
  keep that same camera cold.
- For an interrupted [dome follow](roof.md#follow-dome), check the
  controller. In **Safety**, choose **Verify stop**. It requires a fresh
  reading of both following and motion from the original endpoint.
- Startup never replays a slew, home, unpark, tracking request, power
  switch, dome follow or roof opening. Safety and the independent
  mount watchdog can still act. Neither can run on a powered-off host.

## Watchdog handoff

After a process loss, the independent watchdog stops a slew first.
If the mount can keep tracking, a replacement has the configured interval
to take over. The replacement must start the same mount driver and endpoint,
record a checkpoint and get a reply from its own watchdog. Opening Run
with another setup or a simulator leaves the first watchdog on duty.

A restart waits up to 90 seconds for the watchdog to release the mount.
If startup exits, check the mount, roof and `watchdog.log`. Leave the
watchdog running through an emergency closure. Check the data disk before
retrying. The watchdog records actions only in the original journal.

## Incomplete start

If startup fails before the first equipment reading, the previous sample can
still say **Clean shutdown**. Check **Startup incomplete** in `service check`
or the offline recovery report. It gives the most recent attempt time and
the number of starts since the sample. Check the image folder, the log and
whether the port is already in use before starting again.

On the next successful boot, choose **Run → Review → Incomplete start** to
open the journal entry. The earlier readings keep their original times.
Repeated starts require review. Finish it before a [service update](service-updates.md).

## Local copies

**Setup → Plan → Local copies** defaults to **Keep all**. Choose 7, 30,
90 or 365 days since Guard first confirmed the exact size and SHA-256.
This only changes which files appear for review. Capture never removes
copies on a timer or to make room for a light.

1. Confirm your backup. A receipt proves Guard received the light at the
   time shown. Guard may have since moved or deleted its copy.
2. End the run and finish uploads. Choose **Review**. Each page shows up
   to 12 older lights, oldest confirmations first. Check the dates, names
   and sizes. **Select all** applies to this page.
3. Select the files, then **Remove selected**. Check the list and total.
   **Remove local** permanently deletes those copies. **Cancel** keeps them.
   Reviews expire in two minutes and work once.

Only a configure session at the rig console can do this. The policy is
tied to the Guard destination and the image folder. Capture protects
the latest upload on each camera, current restart frames, local runs
and files without a matching Guard receipt. It checks the actual FITS
with Seiza, the original metadata, size, digest and file identity again
before removal. Linked and changed files stay in place.

If the process stops between the recorded intent and its result, follow
**Run → Check copy → Recheck**. Confirm the image drive is present first.
Capture verifies that copy or records its absence. It never repeats a
deletion after a restart. The journal keeps the original save, upload
and cleanup events. History omits confirmed removals and missing copies
after review.

## Inspect the record

```sh
psf-capture recovery
psf-capture recovery --url http://127.0.0.1:7340 --json
psf-capture recovery --data-dir PATH --json
```

The first two read the daemon. A View token suffices on signed-in rigs.
The last reads `journal.sqlite` directly without starting a daemon, opening
equipment or acknowledging a check. It shows the current checkpoint,
pending original, latest journal sequence, unfinished commands and whether
the list was truncated. **Last active** can also mean a running daemon.
Times in the text report are UTC. Keep JSON private. It can include
equipment identities and sky coordinates.

The journal commits commands and receipts independently. A single transaction
replaces the rig sample when new journal activity is observed, normally
within a second, and at least every 15 seconds while idle. Run and plan
starts, pauses, ends, queued work, device connection changes, mount
checks, task starts and finishes, equipment holds, reservations and
selected safety events request an immediate sample. The offline report
describes work at the sample time. After startup the live report also
shows work recovered from the run journal and the saved plan. Older
samples may omit the target, total or queued work. The labels in the
report cannot issue commands.

A failed boot counts as a restart once the journal records startup.
A session is clean only after all devices have been released. **Last seen**
keeps the time of the actual sample. **Last event** can show a later
shutdown or save. Switching setups starts a new session after the old one
has closed. A restart preserves
the original evidence until the decision and new baseline commit together.
Capture retains damaged samples separately and refuses newer formats.

`GET /api/v1/recovery` and MCP `get_recovery` expose the report. The rig
console sends `session` to `POST /api/v1/recovery/check` and adds the
one-use `review` value for `POST /api/v1/recovery/confirm`. Live, MCP,
the event stream and API tokens cannot confirm. The journal retains the
decision and actor. [Rig alerts](alerts.md) can announce a review or
failed checkpoint with the browser closed.

## Reproduce

Run `python tools/check_restart.py --binary target/debug/psf-capture`
after building. Add `--tray target/debug/psf-capture-tray` to check the
indicator without opening the menu. The test uses a disposable simulator folder and kills the
daemon twice. It checks receipts, an autofocus move, a survey step, offline inspection, stale decisions,
manual resume, a 16-minute gap and a backward clock. For a host reboot, use the
[attended bench checklist](bench.md#restart).
