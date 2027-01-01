# PSF Capture

PSF Capture runs a telescope rig from a phone or computer. The daemon
controls the equipment, saves frames and runs sequences or PSF Guard plans.
Closing the console leaves the run in progress.

See the [design record](docs/design/psf-capture.md) and
[work tracker](docs/design/psf-capture.md#work-tracker).

```sh
(cd console && npm ci && npm run build)   # the console, held in the binary
cargo run -p psf-capture -- run --simulate
# open http://127.0.0.1:7340/ for the console, or:
curl http://127.0.0.1:7340/api/v1/devices
curl -X POST -H 'content-type: application/json' \
  -d '{"command":"move_focuser","position":24900}' \
  http://127.0.0.1:7340/api/v1/devices/focuser/commands
curl -X POST -H 'content-type: application/json' \
  -d '{"command":"expose","seconds":2,"image_type":"light"}' \
  http://127.0.0.1:7340/api/v1/devices/main-camera/commands
curl -X POST -H 'content-type: application/json' \
  -d '{"camera":"main-camera","seconds":2,"step":100}' \
  http://127.0.0.1:7340/api/v1/autofocus
curl -N http://127.0.0.1:7340/api/v1/events
curl http://127.0.0.1:7340/api/v1/journal?limit=20
```

With `--simulate` the rig has:

- a mount: regain's iOptron driver against its wire-level simulator,
  behind regain's position guard. It wanders as real ones do: 6″ to either
  side in right ascension over 5 minutes, and 36″ north in an hour;
- a guide camera;
- a main camera, whose stars blur as the focuser leaves best focus;
- a focuser whose drive has 40 steps of slack, with backlash compensation
  set to approach outward with a 100-step overshoot;
- a filter wheel with L, R, G, B, Ha, OIII and SII.

With Seiza's star catalog installed, both cameras see the stars where the
mount points, so centring, solving and guiding work as on a real rig.
Without a catalog, the guide camera follows the simulated mount on a
synthetic star field. Try a 0.25 s exposure and 4″/px away from the
pole. Solving and centring still need a catalog.

regain's own devices run through `regain-device`, a worker that
`cargo build` puts beside `psf-capture`. Build the workspace first:

```sh
cargo build --workspace
# regain's simulated ZWO cameras, EAF and EFW, through the real worker:
./target/debug/psf-capture run --regain-simulate --focus-overshoot 100
```

With `--simulate` as well, regain's devices are listed as
`regain-main-camera`, `regain-guide-camera`, `regain-focuser` and
`regain-filter-wheel`.

To **set up your own equipment**, build the workspace as above, start the
daemon without naming any, and choose **Set up** on Devices:

```sh
psf-capture run
```

- **Scan USB** lists the native cameras, focusers, wheels and serial
  ports of the daemon's computer. Close other camera programs first.
- **Save as** stores the form as a named setup. Pick a saved setup to see
  changes, inspect **All settings**, **Edit** it or **Remove** it. These
  actions leave the running rig alone.
- **Switch** previews a reconnect. **Switch rig** applies the reviewed
  equipment, travel limits and optics. Release reservations and end runs
  first, including paused plans. Capture checks the selected network drivers,
  installed ASCOM drivers and regain workers. It skips disruptive USB scans.
  An unplugged native camera stays offline until it reconnects.
- **Save & connect** connects the new rig at once, without a restart. It
  is refused while a run, guiding or anything else uses a device.
- The daemon keeps the setup in `setup.json` in its data folder and connects
  the same equipment the next time. Named copies live in `setups.json`.
  Accounts, Live grants and Guard pairing stay separate.
- A native camera that stays in the rig is cooled again as it was. Its
  cooler goes off for some seconds during a change or USB search.
- With accounts, this takes one with the **configure** role.

On **Windows**, choose **Hardware**, enable the device and set **Driver**
to **ASCOM**. Use **Find** to select an installed driver. Run **Driver
setup** on the rig before you **Save & connect**. See [local ASCOM
hosts, sign-in and recovery](docs/ascom.md).

To inspect a [power switch](docs/power.md), enable **Setup → Power**
and choose **Save & connect**. Each output starts read-only. Approve an
auxiliary outlet in Setup before using **Turn on** or **Turn off** in
**Devices** or **Run → Manual → Equipment**.

To **connect through INDI**, select **Hardware** in **Setup**, enable
a camera, mount, focuser or wheel and select **INDI**. Enter the server
as `host:port`, select **Find**, choose the device and **Save & connect**.
See [INDI settings and checks](docs/indi.md).

To **connect through Alpaca**, choose **Hardware**, enable the device
and set **Driver** to **Alpaca**. You can mix native and network devices.

1. Use **Scan LAN** to find servers, or enter `host:port` and use
   **Find**. Select a device from the results. To skip discovery,
   enter its address and device number directly.
2. Choose different devices for the main and guide cameras. Use a
   raw mode with ImageBytes support. Focusers must report absolute
   positions. Leave **Filter order** blank to use the wheel's names.
3. **Save & connect**, check **Devices**, then use **Test frame** on
   **Run**. Check a saved exposure in **History**. After a lost reply,
   check the reported position before requesting another move.

Discovery only runs when requested. Use a trusted rig network for
Alpaca HTTP. See [tested devices and measurements](docs/imagebytes.md).
For all three, see [mount controls and recovery](docs/mount-drivers.md).

### Measure step times

Open **Setup → Devices → Timings** after a few lights. Expand a row
for the median, spread (median absolute deviation), 90th percentile
and links to each event. **Save JSON** exports the readings and
**Earlier** opens the last equipment load with measurements.

`GET /api/v1/timings` and MCP `get_timings` report up to 2,048
successful operations per load. Readout includes download. Light
overhead includes readout and saving. Avoid adding those together.
**Plan estimates** uses the current camera path and the 90th percentile
of at least five readings per step. Review these before using them in
Guard. Capture leaves your plan and timeouts unchanged.

### Check a running rig

Open **Setup → Devices → Rig check**. Use **Refresh** for a new snapshot
or **Save JSON** for a bench log. The device cards below stay live.
Open **Earth rotation** to check coverage or [update the local
bulletin](docs/mount-drivers.md#earth-rotation).
**Network** marks a direct TCP connection. **Remote bridge** marks an
Alpaca or INDI host outside loopback. Verify how the mount, roof and
safety monitor respond if that link drops.

```sh
psf-capture status
psf-capture devices --running
psf-capture doctor --json > rig.json
```

These read `GET /api/v1/report` without probing hardware. They use
`http://127.0.0.1:7340` unless you set `--url`. For signed-in rigs,
use a View token in `PSF_CAPTURE_TOKEN` or `--token-file PATH`.
Tokens require loopback or HTTPS. All three accept `--json`.
The report omits addresses, paths, credentials, driver messages,
target names and coordinates. `doctor` exits nonzero on a failed request
or a blocking finding. Warnings alone leave the exit code at zero.
A clear report only reflects what the daemon has observed.

Use **Run → History** to select a saved frame, then **Check file**.
Choose the result to check again. For a [bench log](docs/bench.md),
use the same URL and View token with `bench`.

```sh
psf-capture bench
psf-capture bench --camera main --last 3 --json > bench.json
psf-capture bench 412 427
```

This reads each file again through Seiza and checks its receipt.
Use the saved IDs shown in History. With no IDs, the default is the
latest save. Missing, changed, invalid or unavailable files, mismatched
metadata, request failures and empty selections return a nonzero exit
code. The rig snapshot describes the current setup. Each new receipt
records its original backend. Older receipts can show **Unknown**.

### Recover a run

After a crash or reboot, restart Capture with the same data folder.
[Start with the computer](#start-with-the-computer) can do this for you.

1. Open **Run → Review**. Check **Last seen**, **Last frame** and the next step.
2. Compare **Previous** with **Checked**. Select a device to fix it. Choose **Recheck**.
3. Choose **Use current** only if you verified the changes. Choose **Resume**
   separately to continue a local run.

Use `psf-capture recovery` to inspect the rig. With the daemon down, use
`psf-capture recovery --data-dir PATH`. See [Restart checks](docs/recovery.md)
for automatic actions, managed plans and the offline record.

### Control a sequence

Use `op` with a running daemon. `run` on its own starts the daemon.
A View token can list, check and show runs. Changing one takes Operate.
Use the same `--url`, `--token-file` or `PSF_CAPTURE_TOKEN` as for status.

```sh
psf-capture op list
psf-capture op check "M 42" --json
psf-capture op run "M 42"
psf-capture op show main-camera
psf-capture op pause main-camera
```

Check the camera ID with `devices --running`. Once `op show` says
**Paused**, use **Step** to save one scheduled frame, or **Resume** to
continue. For example, on the simulator with at least two lights left,

```sh
psf-capture op focus-next main-camera --seconds 0.25 --step 100
psf-capture op step main-camera
psf-capture op show main-camera
```

After the frame saves, use `op resume main-camera` or `op end main-camera`.
Choose focus settings for the focuser in use. `op remove-focus main-camera`
clears a queued sweep. `op queue main-camera dither` queues one dither.
Other choices are `recenter` and `flip`. `op remove-action main-camera`
clears that slot. These controls apply to local sequences.

### Reserve device

In **Run** or **Setup → Devices**, choose **Reserve device**. Select
the device, set **Minutes** and choose **Reserve**. The current light
finishes before a reservation on its camera, mount, filter wheel,
rotator or focuser becomes ready. **Waiting** means a command, motion or
earlier operation still has the device. End a manual loop or guiding
session if needed. Wait for **Ready** and a paused run before intervening.
Independent cameras continue.

Only the reserving operator can start manual work on the device or
release it. Local browsers without sign-ins share the local operator.
Signed-in callers must use the same account and interface, including
the token label when applicable. Safety, Stop and the watchdog keep
priority. A reservation does not make it safe to touch moving equipment.

Tap the device in the Run bar to review the reservation. **Release**,
expiry or a daemon restart clears it. Inspect the rig before **Resume**.

`POST /api/v1/automation/reservations` takes `device`, `seconds` (1–43200)
and an optional `reason`. Read `reservation.ready` on the device before
manual work. Pass `device` and the reservation's `id` to
`POST /api/v1/automation/reservations/release`. The MCP tools are
`reserve_device` and `release_device`.

### Routines

Open **Setup → Plan → Routines**. Pick a camera, select **New routine**
and add steps. Leave **When** on **Manual only** or choose events.
**Check** shows who handles each duty. **Save** applies the list.

Use **Run → Manual → Run once** while idle or paused. Follow the
current and next steps above the preview. **Cancel routine** ends the
list. For a restart, use **Review**, inspect the equipment, then choose
**Reviewed**. See [Routines](docs/routines.md) for triggers and results.

### Pause rules

In **Run**, open **Pause rules**. Choose a rule, set **Minutes**, and
optionally add a reason. Select **Pause rule**. Use **Resume** next to
the countdown to restore it early. The pause ends with the run or a
daemon restart. Reloading the browser keeps it.

You can pause automatic focus, individual focus triggers, dithering or
drift correction in a local sequence or Guard plan. Pausing a rule leaves
work in progress alone. It preserves manual requests, safety checks,
initial centering and required meridian flips. Drift is still measured.
After the pause, outstanding drift or a due dither can trigger before
the next light.

Use `POST /api/v1/automation/policies` with `run` (camera, plan boolean
and started_at_ms), `policy`, `seconds` (1–43200) and an optional
`reason`. Use the same `run` and the pause's `id` from `policy_holds`
with `POST /api/v1/automation/policies/release`. The MCP tools are
`pause_policy` and `release_policy`.

### Equipment hold

Use **Hold all** by **History** for work across the rig. Choose
**Finish frames** to keep the current exposures or **Stop frames** to
interrupt them. Wait for **Held** before touching equipment. If readout
has already finished, a saved frame still counts. You can still take
manual test frames, focus, or use **Stop**. Safety remains active.

The hold survives restart. **Release hold** opens the review. Choose
**Release**, then resume each run or Guard plan when ready. Each resume
checks the rig again. Queued actions stay with their run.

```sh
psf-capture op hold
psf-capture op automation
psf-capture op hold --interrupt
psf-capture op release
```

Use `--interrupt` for the initial hold or while waiting for scheduled
frames to finish. `GET /api/v1/automation` returns the current hold.
`POST /api/v1/automation/hold` takes `{"interrupt":true}` or `{}`.
Pass the current `since_ms` to `POST /api/v1/automation/release`.
The MCP tools are `automation_hold`, `hold_automation` and
`release_automation`.

For a JSON request, replace the name with `--file run.json` or
`--file -` for standard input. Both Check and Run accept a request
like this one.

```json
{"camera":"main-camera","steps":[{"seconds":2,"count":3}]}
```

`op check` exits nonzero for blockers and still prints the report.
`--json` returns the data for scripts. Requests that fail write the error
to stderr. A successful control returns the daemon's current state.
After a lost reply, check `op show` before retrying. The client never
replays commands. Sequence and run output can include targets and device
names. Use `doctor --json` for a shareable rig report.

### Discover local devices

**Stop camera programs first.** Plain `devices` opens cameras.
The following `run` options select native devices and lock Setup.

To **connect real cameras, a focuser and a filter wheel** from the command
line, see what there is, then name it:

```sh
psf-capture devices        # with no other camera program running
psf-capture run --regain-camera "ZWO ASI2600MM Pro" \
  --regain-guide-camera "ZWO ASI220MM Mini" \
  --regain-focuser --regain-wheel --filters L,R,G,B,Ha,OIII,SII
```

- **Capture has not been tried with any of them yet**, only with regain's
  simulated ones. regain's camera drivers themselves are in use in N.I.N.A.
- ZWO cameras need ZWO's own library, `ASICamera2.dll`, which is not part of
  PSF Capture. If N.I.N.A. is installed, the daemon uses its copy.
  Otherwise put it beside `regain-device`, or name it with
  `--regain-sdk PATH`, which goes with the setup page as well.
  `--regain-direct` and `--regain-guide-direct` do without it, for the models
  that `devices` lists under Direct USB.
- Two cameras of the same model need their serials, with
  `--regain-camera-serial` and `--regain-guide-camera-serial`. A connected
  camera's card shows its serial.
- **Gain, offset and cooling** are set on the camera's card, or with the
  commands `set_camera`, `cool` and `cooler_off`. Pause a run for manual changes.
- Select **Cool sensor** in **Run** or **Plan** to wait for a stable temperature.
  Set the target and tolerance in °C, and the settle time and timeout in seconds.
  For example, add
  `"cooling":{"target_c":-10,"tolerance_c":1,"settle_seconds":10,"within_seconds":1200}`
  to a run request. A timeout pauses the run. Check power and the sensor
  reading, then **Resume**. Without this option, capture starts immediately.
- Regain keeps gain and offset for the same camera serial. Restoring cooling
  requires a matching, recent [checkpoint](docs/recovery.md). Stopping the
  daemon directly turns cooling off immediately. Use **End night** first
  for a gradual warm-up.
- Any of these may be off when the daemon starts, or go away. The daemon
  connects them when they answer, and a run goes on.
- QHY cameras go through the same options, but have been tried even less.
- Open **Camera** on a step to override gain, offset, binning, readout or
  crop for those frames. Empty fields use the camera defaults. **Use
  defaults** clears that step's overrides. Focus and test frames still use
  your usual controls. A crop uses pixels after binning, from the top left.
  For example, a step can include
  `"settings":{"gain":120,"bin":2,"region":{"x":0,"y":0,"width":400,"height":300}}`.
  The camera's `modes` lists its choices and alignment limits. The native
  regain driver currently provides readout mode 0.
- Open the frame details in **History** to verify the settings. FITS files
  record the delivered dimensions, gain, offset, binning, readout mode
  and the crop origin in unbinned sensor pixels.

To **connect a mount** from the command line, give its make, where it is connected, and where it
stands:

```sh
psf-capture ports                       # which serial port is it on?
# ask it who it is and where it points; this moves nothing
regain-device ioptron mount status --port COM4
psf-capture run --regain-mount ioptron --mount-port COM4 --site 40.7,-74.0
```

- The makes are `ioptron` (the CEM, GEM and HEM mounts), `zwo` (AM),
  `skywatcher` and `10micron`. **None of the drivers has moved a real mount
  yet**, only simulated ones. Stand beside it the first time, with its power
  switch in reach: a short slew first, then **Stop**, then park and home.
- `--mount-tcp HOST:PORT` reaches a mount on the network. `--mount-baud`
  is for a port with an unusual rate. `--mount-simulate` tries regain's
  simulator of that make, without a mount.
- With `--simulate`, the mount takes the simulated one's place, and the
  simulated cameras see the sky where it says it points. So centring,
  guiding and a whole run can be tried on a real mount indoors.
- The site is in degrees, north and east positive. The daemon needs it to
  know when a target crosses the meridian. A minus sign in front needs
  `--site=-33.9,18.4`.
- iOptron and ZWO mounts are told the site and the computer's time as they
  connect, unless they track or slew. So **the computer's clock has to be
  right**. A 10Micron keeps its own.
- The mount may be off when the daemon starts, and may go away: the daemon
  keeps trying, and connects it as soon as it answers. A guided run goes on
  by itself then. If the mount lost its position meanwhile, it does not move
  until it is found again.
- Stopping the daemon ends a slew, but not the tracking. Park the mount
  first.
- **If the daemon dies**, a small watchdog process stops a slew at once. If
  no daemon is back within 5 minutes, it stops the tracking too. The Equipment
  page and `--mount-stop-after MINUTES` change that time. A daemon that hangs
  for 30 seconds is ended first. The journal and `watchdog.log` in the data
  folder say what was done.
- The watchdog only stops the mount, unless the rig has a [roof that may be
  closed](#close-the-roof): then it parks the mount and closes the roof. It
  cannot help when the computer itself stops, or when something ends it along
  with the daemon. A systemd unit of your own needs `KillMode=process` for
  that reason.
- To go on with another program after a crash, start the daemon again and
  stop it with Ctrl+C. Otherwise the watchdog stops that program's tracking.
- A Sky-Watcher has no limits of its own, so do not leave one alone.

### Set mount limits

In **Setup → Mount limits**, enter the altitude and declination ranges
you have checked for this rig. **Add horizon** lists obstacles in order
of azimuth, starting at north (0°) and moving east. Capture interpolates
between points, including across north, and keeps the higher of the
horizon and minimum altitude. **Pier limits** are signed hour angles
in hours for the reported side of the pier. Negative is before transit.
For a slew, Capture estimates the destination side from the hour angle.

Capture checks targets before a slew, checks each second of a proposed
sky exposure and watches tracking even during a pause. A violation
stops tracking. See **Mount** or **Safety** for the reason. Stop and park
stay available. Verify the mount's position after power loss. Enable
**Home path clear** only after checking the entire path to home.

Keep physical stops and controller limits in place. These checks depend
on the reported position, side, time and site. They cannot predict a
controller's exact slew, flip, home or park path, or prevent a collision
between readings. Test under supervision before using a new setup.

### Tray shortcut

Build the optional indicator with `cargo build --release --locked -p psf-capture-tray`.
Run `psf-capture-tray` in your desktop session. **Open Run** goes straight
to the console. **Quit tray** leaves the service running. See
[status and restart times](docs/recovery.md#tray-shortcut) for setup and limits.

### Start with the computer

This has the computer start the daemon, and start it again when it crashes.
What follows `--` is what `psf-capture run` is given:

```sh
psf-capture service install -- --listen 0.0.0.0:7340
```

The installer records an absolute data path and the identity of its
journal. Check the job after installing or restoring a rig.

```sh
psf-capture service check
psf-capture service check --data-dir /path/to/rig --json
```

Use the same folder passed to `service install -- --data-dir ...`.
**Journal matched** confirms the job points to this journal. The check
shows the startup trigger and last session. Use `psf-capture status` to
verify the daemon is running. See [restart checks](docs/recovery.md)
if the drive is missing or the journal differs. Reinstall older jobs once
to enable this protection.

- On Linux and macOS, run it as yourself. It asks for the password with
  `sudo`. On Windows, run it in a terminal opened as administrator.
- On Windows, installation detects ASCOM in the saved setup. The task
  starts at your next sign-in and runs in that desktop session. To install
  before adding a COM driver, use `psf-capture service install --at-sign-in`.
  Reinstall after adding COM to a rig that started at boot.
- Other rigs start at boot as your account. For a [local update](docs/service-updates.md),
  stop the rig, preview the new release and use `service update --from DIR --apply`.
  The job keeps its options and stays stopped until you start it.
- `psf-capture service stop` stops it, also when the computer starts anew,
  until `psf-capture service start`. `psf-capture service remove` undoes the
  installation and leaves the data.
- It is started again after 5 to 10 seconds on Linux and macOS, and within a
  minute on Windows.
- Its log is `journalctl -u psf-capture` on Linux, and `daemon.log` in the
  data folder elsewhere.
- On Windows it is a task in the Task Scheduler. It reaches no network
  drives, so keep the images on a disk of the computer.
- Have the computer never sleep, and set its firmware to switch on when the
  power is back. A computer without a clock battery has the wrong time until
  it reaches the network.

### Use it from a phone

To open the console on a phone, add an account, then serve your network:

```sh
psf-capture users add yourname --role operate   # asks for a password
psf-capture run --simulate --listen 0.0.0.0:7340
```

The daemon prints the address to open. To skip typing the password on the
phone, sign in on another device, such as the rig's own computer, choose
**Pair phone** at the foot of Devices, and scan the code it shows with
the phone's camera. The code works once, within 5 minutes.

To disconnect one browser, open **Setup → Devices → Sign-ins**, find its
browser and sign-in time, then **Sign out → Confirm**. Other sessions
stay open. Each account sees only its own devices. API tokens cannot
manage them. **Journal** shows the account and token label for manual
commands, marks MCP requests and labels automatic commands separately.
Entries from older releases keep their original wording.

The computer's firewall may ask once whether to let it through. The
connection is not encrypted, so use a network you trust, or put an HTTPS
proxy or a VPN in front.

- A **view** account watches the rig. An **operate** account also commands
  it. A **configure** account also changes the equipment.
- With no accounts, the daemon serves its own computer only and asks for
  no sign-in. With accounts, everyone signs in, on that computer too.
- `psf-capture users` also lists and removes accounts and changes a role
  or password. A running daemon follows at once. If it runs with
  `--data-dir`, give `users` the same one.
- A sign-in lasts 30 days, across restarts.

The console is a React app in `console/`. It works on phones and desktops.

- **Run** opens on the active camera. **Sequence** sets the steps and
  rounds. **Start run** saves each frame. **Now** and **Next** show what
  the rig is doing and which frame is coming up. Before starting, **Test frame**
  takes a two-second unsaved light through the current filter. Use **Stars**
  to mark detected stars on a live or saved frame.
- **Check** previews frame order, exposure time, limits and equipment.
  **Blocked** lists what to fix. **Busy** means a device is in use.
  Automatic flats show a time range. Totals exclude setup and readout.
  Viewers can check saved sequences. Start checks the live rig again.
- **Pause** finishes the current frame and opens **Manual**. Adjust
  **Equipment**, take a **Test frame** or use **Focus now** on the current
  filter. Test frames default to unsaved. **Resume** continues the sequence
  without counting any manual frames.
- **Loop** repeats unsaved previews, even with **Save** checked. Choose
  a camera and open **Manual**. Set **Seconds** and **Type**, then start
  **Loop**. Nudge the focuser while you watch HFR. **End loop** finishes
  the current exposure. **Abort** interrupts it on supported cameras.
  A loop keeps going if the browser closes. End it before resuming.
- **Step** takes one sequence frame and pauses again. It runs queued work
  before a light. Only a saved frame counts. On the last frame, the run
  finishes. The dither interval survives pauses and restarts. Step applies
  to local sequences. Guard chooses its own next light.
- Enable **Cloud hold** under **Centre target** or in **Plan**. If stars
  disappear, the rig finishes the light, stops guiding and parks. **Run**
  shows the reason, next retry and time left. Every five minutes the rig
  checks safety, any roof and the target before trying two unsaved lights.
  Automatic retries need a safety source. After one hour of holds that
  night, imaging ends. A plan still runs its end-of-night routine.
- **Flat** steps default to **Fixed**. For automatic exposure choose
  **Panel** or **Twilight**, then set the target in ADU, tolerance and
  exposure limits. Prepare the panel or point at the twilight sky first.
  [Panel controls](docs/flat-panel.md) are in **Devices** and paused
  **Run → Equipment**. Park before moving a cover. Choose the
  filter and optional mechanical angle. **Add step** copies the settings
  for the next filter or angle. Set **Lamp** to a device level for that
  step, or leave it blank for manual illumination. Automatic levels turn
  off on pause, failure and step completion. Check **History → Lamp**.
- The first flat is an unsaved probe. The app adjusts exposure and checks
  every frame. A frame only counts when its median is within tolerance
  and at most 0.1% of pixels reach 65000 ADU. After eight misses or an
  unreachable limit, adjust illumination and **Resume**. Automatic flats
  respect Safety. They stop guiding started by the run and wait for you
  to stop any other guider. **History** shows the exposure, gain, offset,
  binning and readout for matching darks.
- **[Pause rules](#pause-rules)** temporarily disables a rule. The run
  continues unless you also choose **Pause**.
- **Focus next** queues one autofocus sweep before the next light, after
  the filter change. **AF settings** changes this sweep only. **Remove AF**
  withdraws a queued sweep. **Cancel AF** restores the previous position.
  Cancelling a requested sweep in progress or failing to focus pauses the run.
- **Manual** also works between runs. Set **Seconds** and **Type**, then
  select **Expose**. **100%** loads native pixels where you zoom.
  **Stars** marks measured stars. **Color** switches a Bayer frame to
  monochrome and back. **Fit** returns to the overview.
- **Field** compares sharpness across nine regions in a live or saved
  frame. Tap a region to zoom there. Each shows median HFR in pixels and
  the star count. Smaller radii indicate tighter stars. Amber marks larger
  radii within that frame. Dim regions have fewer than three usable stars.
  **Spread** compares the softest and sharpest corners relative to the
  median region. **Corners** compares mean corner HFR with the centre.
  Check several frames before adjusting optics.
- **[Stack](docs/live-stacking.md)** aligns saved lights as the run goes.
  Watch the light count and total exposure. **Single** returns to the
  current frame. Stacking leaves the files and run counts alone.
- **Last saved** shows that camera’s latest saved frame and its time
  until a live image arrives. If the file is missing or changed, restore
  the original and tap **Retry**, or choose another frame in **History**.
- **History** opens an earlier exposure while the current run continues.
  **Live** returns to the newest frame. The journal links to saved frames.
- **Setup** opens Devices, Mount, Focus, Guiding, Plan and Safety.
  **Abort** stops one device. **Stop** is available on every page to
  operators and stops all mounts, focusers and exposures.
- **Journal** searches recent events by device ID, event number or text.
  Choose **Files** for file paths or **Alerts** for events needing attention.
- The bell opens **Journal → Alerts**. The newest 30 live alerts in this tab
  link to the affected run, equipment, safety checks or completed frames.
  **Clear alerts** leaves the journal intact. Fresh events can trigger an
  alert. Opening the page or replaying missed events cannot.
- Choose **Enable** to allow [browser notifications](https://developer.mozilla.org/en-US/docs/Web/API/Notifications_API/Using_the_Notifications_API)
  for this tab. Target names, frame counts and actions can appear on the
  lock screen. Driver messages stay in the console. Use a secure connection
  or localhost. Live uses the browser's built-in notification support.
  Only a local console can register a notification worker. Sign-out clears
  the tab's alerts. Keep the console open and connected. Alerts can be
  missed when the browser sleeps or loses its link.
- Set up [rig alerts](docs/alerts.md) for delivery with the console closed.
  **Journal → Alerts** shows delivery status. A configure session can
  choose **Send test**.

The daemon also builds without the console and then serves build instructions.

For development, run the daemon and, in `console/`, `npm run dev`. Regenerate
the console's types after changing `capture-types` with the following command.

```sh
UPDATE_TYPES=1 cargo test -p capture-types --features ts
```

After changing Guard or Seiza, run `cargo fetch --locked` and
`python tools/check_seiza.py` (Python 3.11+). The check reads Guard's
committed lockfile from Cargo's cache. Pass `--guard <path>` to use a
local Guard repository containing the same revision. Keep the shared
Seiza versions, sources and checksums in sync.

Run `python tools/check_nights.py` for a [72-hour simulated soak](docs/fault-tests.md).
Use `--short` for the one-day CI exercise and `--seed` to replay a fault order.

Run `python tools/check_director.py` for the [13 Director cases](docs/director-matrix.md).
Use the [Guard server check](docs/director-matrix.md#test-a-guard-server) to verify uploads, grades and reconnection.
It checks simulated FITS uploads against the journal and coordinator receipts.

Run the browser checks from a checkout with the console built. Each test
starts its own simulated daemon on loopback and uses a temporary data
folder. CI keeps a screenshot, trace and daemon log on failure.

```sh
cargo build -p psf-capture --locked
cd console
npx playwright install chromium webkit
npm run test:browser
```

**Setup → Local files** selects 16-bit FITS (default) or XISF. For equipment
named on the command line, use `psf-capture run --simulate --image-format xisf`
to try XISF. Seiza writes the original sensor values and the same capture
keywords in either format. **History** reads both, including older frames
after a switch. PSF Guard plan captures and guide dark libraries stay in FITS.

Turn off **Save** or pass `"save": false` for an unsaved frame. Saved files
go in `images` in the data folder, or where `--images` says, grouped by night.

```text
images/2026-12-21/LIGHT/2026-12-21_23-15-02_main-camera_LIGHT_Ha_300s_0007.fits
```

- A file appears under its name only once it is whole and on the disk,
  and none is ever replaced. The journal has its SHA-256.
- **Setup → Optics** adds the telescope, focal length and aperture to the
  main camera’s images. Match a filter name to its wheel slot for
  bandwidth (`PGBAND`). Site and requested target coordinates are separate
  from measured pointing.
- **Plan** lists binning, readout mode, gain and offset for each filter.
  Requested sky angles use **PA**. A managed plan needs a connected
  rotator for these requests. A confirming solve follows each turn.
  The FITS header records the requested angle (`PSFREQPA`), last centering
  solve (`PSFSOLPA`) and stable motor position (`ROTMECH`) when available.
- Managed lights include their PSF Guard capture ID (`PGCAPID`).
  `PGGRMS` is the total RMS in arcseconds from settled guide samples
  during that exposure. Unavailable values are omitted. Star measurements
  made after saving stay in the journal so the file and upload agree.
- Run `uv run tools/check_fits.py` to check four simulated captures with
  Astropy and compare them with the journal and upload.
- An exposure to be saved is refused while the disk has less than 2 GB
  free; `--keep-free` changes that. The daemon deletes nothing.
- **Retry save** writes the last failed local exposure again with the original
  pixels, filter, target and camera settings. A temporary error uses the
  run’s retry schedule. **Pause** to fix the folder and use **Retry save**
  without resuming. Check the count before **Resume** or **Step**.
  A new exposure replaces the in-memory copy. Restarting loses it too.
  Previews, rejected flats and managed deliveries have no manual save retry.
  The device command is `{"command":"retry_save","issued":71}`, where
  `71` is the current frame’s `retry_save` value. MCP uses `command_device`.
- A storage check or write has 30 seconds. A timeout pauses capture. Wait
  for **Frame saved** or check the image folder before resuming. The
  journal tracks each write through the final rename. On restart, verified
  files count once. Incomplete `.part` files remain outside History and
  uploads. If the destination changed, restore the original image folder
  or move the conflicting file aside and restart.
- Its stars are found afterwards, while the camera takes the next frame.
  When frames come faster than that, some are saved but not measured.
- The daemon starts up to two separate preview workers on demand. A busy
  preview or failed tile leaves the solver, guider and camera free. Zoom
  tiles use the same Seiza stretch as the overview. **Retry** requests a
  fresh preview after an error.

Seiza’s Hocus Focus 4 detector measures star count, half-flux radius
(HFR), HFR spread, background and noise. **Setup → Optics → Star detection**
sets the main camera’s preset. Start with **Standard**. For stars covering
few pixels try **Wide field** (around 1.2″/px or higher). For stars covering
many pixels try **Long focal length** (around 0.6″/px or lower).
Frame details show the preset. Solving, cropping and binning leave it
unchanged. Recheck any HFR limits after switching presets.

A light is also plate solved, with Seiza, and the console shows where it
points, its scale and rotation, and how far off the mount was. This needs
Seiza's star catalog. Install the blind index too for all-sky searches.
Capture checks the Seiza or PSF Guard location, or the folder named by
`--catalogs`. For a faster first solve, set **Focal length** in **Optics**
to the effective focal length in mm, including any reducer. Seiza uses it
when the camera reports pixel size and binning. Later solves prefer the
last measured scale for those optics, adjusted for binning. Missing or
incorrect settings still allow blind search and a range of scales around
a trusted mount position. Open **History** to inspect saved solutions.

To **centre on a target**, type its name on the Mount page and pick it from
the list, or give its coordinates there or with the API. The mount slews there, the camera takes a frame, the frame is solved,
and the mount is corrected, until the target is close enough to the middle:

```sh
curl -X POST -H 'content-type: application/json' \
  -d '{"camera":"main-camera","on":{"name":"M 42","ra_hours":5.5881,
       "dec_degrees":-5.3911,"seconds":5,"tolerance_arcsec":60}}' \
  http://127.0.0.1:7340/api/v1/centering
```

- Names come from Seiza's object catalog (`objects.bin`), found where the
  star catalog is. `M 42`, `ngc7000`, `Barnard 33`, `Vega` and `veil` all
  work, and so do some popular names the catalog lacks, such as the Heart
  Nebula.
- For planets, comets and minor planets, [fetch a table](docs/moving-targets.md)
  for the site first. For example, `psf-capture ephemeris Mars --site 40,-75`
  sends that site to NASA/JPL. Select the result in **Mount** or **Run**.
  Search, centering and capture then work offline. For [moving-target guiding](docs/moving-targets.md#follow-target),
  enable **Guide lights**, set the scale and choose **Follow target**.
- Changing the name clears coordinates that came with the old one. Those
  you typed stay.
- `GET /api/v1/targets?name=veil` gives the same list.
- Coordinates are J2000, as catalogs give them. The page reads `5 35 17`,
  `5h 35m 17s` and `5.588`, in hours for RA and degrees for Dec.
- Centering allows five pointing attempts and up to three angle corrections.
  The default pointing tolerance is one arcminute.
- Its frames are not saved. One that cannot be solved is taken once more,
  for twice as long.
- **Cancel** stops the mount where it is. **Stop** does too. Until the
  centring ends, the mount, camera and filter wheel take no other command
  but an abort.
- The mount is never told that it points elsewhere (no sync), so its own
  idea of where it points is left as it was.
- Unpark first. Centering turns tracking on.
- **Sky angle** is optional. On **Mount** without a motor, turn the camera
  by the signed correction and choose **Verify** within five minutes.
  Check the measured angle again. Sequences and plans with a requested
  angle need a connected motor.
- In **Setup**, enable **Rotator** and select an installed ASCOM driver
  or enter an Alpaca host, port and device number. Choose the mechanical travel range and reverse the direction if
  a positive motor move reduces the measured sky angle. Restricted travel
  blocks turns across zero and ambiguous half turns. Leave the whole
  circle enabled only on hardware with the necessary clearance.
- The driver requires mechanical position and moves. It accepts the older
  connected property and asynchronous connections documented in the
  [ASCOM interface](https://ascom-standards.org/help/html/Methods_T_ASCOM_DeviceInterface_IRotatorV4.htm).
  The loopback tests exercise both. Verify actual limits and direction
  under supervision before using a real rig.
- Every correction requires a new solve. Capture checks both the sky
  angle and the field center again, including after a flip. A turn
  invalidates the previous guide calibration.
- A mount that has lost its position is refused until it is found again,
  as below.
- Check the path for cables and obstructions. Set the mount's own
  limits and configure **Mount limits** before testing a slew.

**Polar alignment** works from three solved fields. Stay with the rig.
Tested in simulation. See [the equipment checklist](https://github.com/theatrus/psf-capture/issues/32)
for field checks.

1. Set the site and check the clock, camera scale and star catalog.
   Pause capture and stop guiding. Track a field away from the pole
   with room for two moves on the same side of the meridian.
2. In **Mount → Polar alignment**, choose the camera, exposure, RA step
   and direction. **Start alignment** takes an unsaved frame, then slews
   and solves twice at the same declination. It checks the path against
   10° altitude, the meridian and configured limits. No automatic unpark,
   sync or return slew.
3. Wait for **Adjust mount**. Move the mount base in small steps.
   **Raise** and **Lower** change the pole's elevation. **East** and
   **West** indicate where to move the axis. Knob direction depends on
   the mount. Leave the camera rotation and clutches fixed. Check the
   next reading after each adjustment.
4. **Finish** saves the starting and final errors. **Stop alignment**
   interrupts the routine. It also ends on a failed solve, unexpected
   motion or after 30 minutes. Check tracking and recenter before
   resuming a run.

The solver uses each exposure midpoint to project the field into local
horizon coordinates. The plane through the three directions gives the
rotation axis. Each new solve at the last position updates the axis using
the camera orientation. A stiff optical path and reliable tracking
matter. Review the latest result on **Mount** or `GET /api/v1/polar`.

**Pointing survey** checks up to 12 fields on one side of the meridian.
Track a clear field. Choose **Mount → Pointing survey → Preview grid**.
Review the route and select **Start survey**. Follow the image and next
slew on **Run**. **Stop survey** interrupts the work. The mount stays
at the last position. Use [Model check](docs/pointing-survey.md#model-check)
to test a fit, exclude a field or export the measurements. This leaves
the mount's model intact. Read the report before resuming a run.

For ASCOM or INDI, follow [Verify position](docs/mount-drivers.md#verify-position)
after a disconnect or interrupted session. This holds motion through
restarts until the rig has three consistent readings and you check the
reference. Regain's native mounts have their own recovery controls.

Most mounts count their steps from where they stood when they were switched
on. After a power cut away from home that count is wrong, and a slew could
end in the pier. When the daemon sees this has happened, the mount's
position is **Unknown**, and it is not slewed, parked or tracked. The Mount
page and the mount's card then offer the ways back that the mount has:

- **Find home** searches with the mount's home sensors, and its position is
  known afterwards. The mount turns on its own from a place it does not
  know. Check pier and cable clearance first. Use **Stop home** to
  interrupt it. The mount and its cameras stay reserved until two fresh
  readings confirm a stationary home or the search ends. Check **Last
  home** for the time and confidence. A failed or interrupted search
  blocks motion and Resume until you verify position or repeat the search.
- **Set home** takes where the mount stands as home. Put it there by hand
  first: counterweight down, telescope at the pole.
- **Confirm position** accepts what the mount reports. Take a light first,
  and check **Mount offset** under the image on **Run**.

With the API they are the mount commands `find_home`, `set_home` and
`confirm_position`. A mount that has not lost its position goes home with
**Find home** too. A return to the expected position without sensors
may leave the position **Assumed**. The verification window is five minutes.
The journal records the result for this mount connection across restarts.
Always check the equipment before **Resume**. Homing leaves the run paused.

Capture keeps [Regain mount memory](docs/mount-drivers.md#mount-memory)
per connection in the data folder. Keep the JSON and its `.connection`
file together. After upgrading from a make-only file or losing the file,
verify the position before moving. A simulator only uses a file when you
choose one with `--mount-state FILE`.

**Autofocus** sweeps the focuser through focus, fits a curve to the stars'
HFR as Hocus Focus does, and moves to its lowest point. Set the step so
that the stars at the ends of the curve are 2 to 4 times larger than in
focus. **Cancel & return** puts the focuser back where it started. **Stop** ends the
run and leaves it where it is. While a run is under way, the camera,
focuser and filter wheel take no other command but an abort. It has only
been tried on the simulated rig so far.

Set **Refocus triggers** on the Focus page or with the API.

```sh
curl -X PUT -H 'content-type: application/json' \
  -d '{"request":{"camera":"main-camera","seconds":2,"step":100},
       "filter":true,"degrees":2,"hfr_percent":15,"minutes":60}' \
  http://127.0.0.1:7340/api/v1/autofocus/triggers
```

- It is looked at before each light that is saved, and at no other time.
  The light waits for the run, so its command takes that much longer.
- Any one is enough: another filter than at the last run, a focuser this
  much warmer or colder, stars this much larger than just after the last
  run, or this long since. Leave one out to turn it off.
- **HFR limit** sets an optional ceiling in native pixels. Capture runs AF
  to establish focus, then checks the previous saved light before the next
  one. A 2×2 light at 2 px counts as 4 px. An over-limit light gets one
  AF attempt. A poor verification or missing star measurement holds the
  run. Check the field and use **Run AF** before resuming. Pausing the HFR
  trigger suspends automatic sweeps and leaves the limit in force.
- **Temp moves** adjusts focus between saved lights. Enter measured steps
  per °C, including the sign. With −20 steps/°C a 2 °C drop moves out
  40 steps. **Move limit** bounds the correction from verified focus and
  each move including backlash. Capture skips out-of-range predictions.
- Check driver and firmware settings first. Capture reads
  [TempComp](https://ascom-standards.org/help/html/P_ASCOM_DeviceInterface_IFocuserV4_TempComp.htm)
  on ASCOM and Alpaca. If the driver cannot report the setting, confirm
  **Driver off** only after disabling other temperature compensation.
- **Use reference** starts the first AF sweep after restart or six hours
  idle near the predicted position. Capture requires matching equipment,
  filter, motor position and a verified reading within 30 days. It still
  checks focus with a sweep. A manual move cancels reuse. Run AF to reset.
- The API accepts an optional `thermal` object with `steps_per_c`,
  `max_steps`, `use_reference` and `driver_off`. Pause **Temperature**
  in Run to suspend automatic moves and the temperature trigger.
- Without the limit, optional triggers can fail or be cancelled and the
  light can still go ahead at the old focus. **Stop** refuses the light.
- The settings are kept across restarts.

Open **Setup → Focus → Focus files** to review saved image sizes.
Choose **Protect** to keep a sweep. To free space, select completed
sweeps, choose **Preview**, check the folders and choose **Remove frames**.
Removal is permanent. The journal and reports stay available. Keep a
copy for [replay](docs/focus-replay.md) before removing images.
Only Configure users can change protection or remove frames.

To measure focuser backlash, pause the run and use **Setup → Focus**.

1. Run **Autofocus** near best focus. Check the curve and set the
   step, seconds and points per side. Enable **Save frames** for replay.
2. Open **Backlash**. Choose two or three pairs. Leave **Firmware
   correction** at **Unknown** unless you checked the driver or device.
3. Check the displayed travel and frame count. **Measure backlash**
   runs outward and inward sweeps through the current filter.
   **Cancel & return** restores the starting position. **Stop** leaves
   the focuser in place.
4. Select each curve and review the shift and uncertainty in steps.
   **Save JSON** exports the report. Reopen it in **Journal** by
   searching for `Backlash`. Resume the run when ready.

Capture skips its own overshoot during measurement and uses the normal
approach on return. The test leaves your focus settings and queued AF
alone. Capture suggests an overshoot only when the shift is clear and
firmware compensation is confirmed off. Check the [measurement rules](docs/design/psf-capture.md#autofocus-as-built)
before changing your setup.

`POST /api/v1/autofocus/backlash` and MCP `measure_backlash` take
`{"request":{"camera":"main-camera","seconds":2,"step":100,"side":4,"save":true},"pairs":2,"firmware":null}`.
Use the camera ID from Devices. Watch `GET /api/v1/autofocus` and
cancel with `POST /api/v1/autofocus/cancel`.

Under **Focus → Filter offsets**, choose a reference and one filter, then
**Measure**. Each pair runs autofocus once through each filter. Start near
focus. Measure 2–5 pairs at a time. The table shows the median shift in
steps and its sample standard deviation over the last 20 pairs per filter.
**Cancel & return** restores the starting filter and position. **Stop**
ends motion immediately. Check both before continuing.

Choose **Use offsets** after measuring every filter you plan to use.
Manual AF, **Focus next** and automatic sweeps then use the reference.
Each light checks the imaging filter and its absolute position against
that reference. A missing offset, failed sweep, changed equipment or
position mismatch blocks the light. The first light after a restart
requires fresh reference focus. Pause to **Disable**, measure more pairs,
or **Clear** the table before changing the reference or equipment.
Use `GET /api/v1/autofocus/offsets` to review the individual pairs.

A run's frames are saved in a folder of its own, unless **Save frames** is
off or the request says `"save": false`:

```text
images/2026-12-21/FOCUS/2026-12-21_23-14-55_main-camera/
```

- `run.json` beside them has the run's settings, its curve and result, and
  for each frame its file, the focuser's position and what was measured.
  To have someone look into a run, send them the folder.
- A run takes 10 frames or more. From a 26-megapixel camera, that is
  0.5 GB. Delete the folders you do not need; the daemon keeps them all.
- If the disk is full or fails, the run goes on without saving, and says
  so.

To check a saved sweep offline, run
`psf-capture replay-focus <folder>`. Add `--field` to [compare individual
stars](docs/focus-replay.md#inspect-focus-across-the-sensor) and measure
focus differences across the sensor. Replay reads FITS or XISF frames
beside `run.json` and verifies available receipts. It prints a JSON
comparison and exits with an error on mismatch.
See [Focus replay](docs/focus-replay.md) for external references and tolerances.

**Guiding** keeps a star in its place with small moves of the mount, from
the Guiding page or with the API:

```sh
curl -X POST -H 'content-type: application/json' \
  -d '{"settings":{"camera":"guide-camera","seconds":2,"scale_arcsec":4}}' \
  http://127.0.0.1:7340/api/v1/guiding
curl -X POST -H 'content-type: application/json' -d '{"pixels":5}' \
  http://127.0.0.1:7340/api/v1/guiding/dither
curl -X POST http://127.0.0.1:7340/api/v1/guiding/stop
```

- To check a star, open **Guiding**, choose the camera and use **Loop**.
  The ring marks a candidate. Check **Profile**, SNR and HFD while
  adjusting focus. **Saturated** means you should shorten the exposure.
  Use **End loop** before **Start guiding**. **Locked** shows the actual
  guide measurement and its frame. **Star lost** clears the marker.
- **Pulse test** sends one pulse per tap, from 1 to 3,000 ms. Check that
  the mount can move safely and is tracking. Pause the run and stop
  guiding first. A preview loop can stay on. Check **Journal** for the
  result and check the mount before repeating any uncertain move.
- Set **RA guide** to **Predictive PEC** in Guide or a run. Enter
  **Worm (s)** for a known period or leave it blank to learn from guide
  frames. The live report shows the estimate once it changes from
  Tomoshibi's starting value. Hysteresis stays the default.
- Use [Guiding Assistant](docs/guide-assistant.md) from pause to
  measure drift, fast motion and optional Dec backlash. A two-minute
  sample adds suggested settings. Review them before making changes.
- **Last frame** marks an older guide preview when rendering is delayed.
  **Retry** reads the latest available image without taking an exposure
  or sending a pulse. A fresh preview restores the current star status.
- To correct hot pixels, [build guide darks](docs/guide-darks.md).
  Cover the guide camera, take the stack, then uncover it. Review the
  master and choose **Dark** or **Defects**. New masters start **Off**.
- The guider is [tomoshibi](https://github.com/theatrus/tomoshibi), a Rust
  port of PHD2's guiding core. PHD2 itself is not needed.
- `scale_arcsec` is the guide camera's scale, in arcseconds for each pixel.
  The size of its corrections and calibration steps follows from it. To
  find it, take a light with the guide camera: solving it tells. Without a
  scale, PHD2's defaults are used and errors are shown in pixels.
- It picks the star by itself, and uses several when it can. The first time
  it calibrates, which takes a few minutes. Do that away from the pole,
  where a mount's right ascension hardly moves a star.
- **Calibration** shows the age, pier side, steps, rates and axis angles.
  Each pier side has its own calibration. Capture checks the mount,
  rotation, image scale, frame size and guide rate before reuse.
  Choose **Recalibrate** after adjusting the guide camera.
- **Poor calibration** applies to new and saved calibrations. **Warn**
  keeps guiding with a warning. **Retry once** makes one new measurement
  and holds on a second problem. **Hold** waits for operator review.
  A failed measurement never counts as valid. A held local run or Guard
  plan pauses before the next light. Check **Guiding**, adjust the rig,
  start guiding with **Recalibrate**, check RMS and **Resume** on Run.
  API clients can set `settings.poor_calibration` to `warn` (default),
  `recalibrate` or `hold`. The `held` stage includes the reason.
- **Dither** moves the star's place at random, by up to so many pixels along
  each axis, and the mount follows.
- A lost star is waited for. A slew, a centring or parking goes ahead and
  ends the guiding, and so does **Stop**.
- Choose **Guide scope** to keep guiding through autofocus. With **Off-axis**
  (`off_axis: true`), the guider pauses corrections and exposures during
  the sweep. It keeps its calibration and settles again before the next
  light. A cancelled sweep restores the original guiding session. **Stop**
  ends it.
- **History** on the guide camera shows up to four frames before a loss
  and two after. Capture limits these snapshots to one group per 30 seconds.
  The journal records losses, starts, calibration, dithers and stops.
  Find the full PHD2 log in `guiding/logs` in the data folder.
- [Compare logs](docs/guide-replay.md) offline with
  `psf-capture replay-guide capture.txt phd2.txt`. Add `--strict` to
  require both controllers to match the recorded corrections.
- [Compare guide blocks](docs/guide-replay.md#compare-blocks) from
  one rig and field with `psf-capture compare-guide trial.json`. Set the
  RMS margin and minimum sample count before the trial.
- [Check star positions](docs/guide-replay.md#record-guide-stars) with
  `psf-capture record-guide stars` while PHD2 is guiding locally.
  Run `psf-capture replay-stars stars` offline.
- It has only been tried on the simulated rig so far.

Start an **exposure run** from **Run** or with the API. This example repeats
10 × 300 s in Ha followed by 5 × 60 s in L twice.

```sh
curl -X POST -H 'content-type: application/json' \
  -d '{"camera":"main-camera","rounds":2,"steps":[
       {"filter":"Ha","seconds":300,"count":10},
       {"filter":"L","seconds":60,"count":5}]}' \
  http://127.0.0.1:7340/api/v1/exposures
```

- It goes on with every console closed. Each camera can have one run.
- Automatic focus triggers apply to saved lights. For one extra sweep,
  send an autofocus request to `POST /api/v1/exposures/{camera}/focus`.
  Its camera must match the path. Use `DELETE` at the same path to remove
  the request before the sweep starts. A queued sweep stays with the run
  through a pause or restart and skips calibration and manual frames.
- **Pause** and **End run** let the frame under way finish. **Stop** ends
  the frame at once and pauses the run.
- With a target (`"center_on"`, with the fields that `"on"` has above) it
  centres before its first light, each time it is resumed, and when it
  finds the mount moved between two frames. A frame taken while someone
  moves the mount is spoiled, but it still counts.
- With `"guide":{"settings":{…},"dither":{"every":3,"pixels":5}}`, where the
  settings are those above, it guides from before its first light until it
  pauses or ends, and dithers after every third light. Each light waits
  until the guiding has settled, for a minute at most.
- Without a guide camera, enable **Mount dither** on a tracking mount
  with pulse guiding. Set **Every** in saved lights, **Radius** in ms of
  pulse time per axis and **Settle** in seconds. **RA only** avoids
  declination backlash. For example, set
  `"mount_dither":{"every":3,"radius_ms":250,"settle_seconds":2,"ra_only":true}`
  on a sequence or a Guard plan. Leave `guide` off. Use **Next light → Dither**
  during a sequence for an earlier move. It resets the interval.
  The journal shows the signed moves and actual wait. The wait is timed,
  without a guide star to verify the result.
- If the guide star disappears during a light, Run shows the elapsed time.
  By default it waits 30 seconds, finishes the light, flags it with
  `GUIDELOS` and tries twice to settle before taking another. To interrupt
  and repeat the light instead, set
  `"loss":{"after_seconds":30,"interrupt":true,"retries":2}` inside `guide`.
  Camera failure skips the grace period. A confirmed abort does not count.
  Run pauses when retries run out or you stop guiding. If you started
  guiding separately, you keep control of that session.
- With a target and `"flip":{"at_minutes":5}` it takes the target past the
  meridian. A light that would not end before the flip is not begun. Five
  minutes after the target has crossed, the run sends the mount there again,
  which changes its side of the pier, and centres and guides anew.
- A mount that may not track up to there needs a `"track_until_minutes"`
  too: `-10` has it stop ten minutes before the meridian and stand still
  until the flip. Keep the mount's own limits enabled.
- Set **Mount limits** for the site. Before a flip, Capture checks the
  target against the horizon through the wait, estimated centring,
  optional AF and the next light. Pier limits apply while tracking and
  on the expected destination side. A blocked run pauses with the
  interval and limit. Check the mount and sky before **Resume**.
- **Refocus** repeats the camera's saved AF sweep on a side change.
  **Park on failure** parks a mount that fails the side check when its
  position is known. An operator stop takes priority.
- To rehearse under supervision, pause the sequence. In **Mount**, use
  the current target and open **Flip check**. Once the target has
  crossed and the delay has elapsed, **Check flip** previews the move.
  **Flip now** slews, solves and verifies the opposite side. It restores
  active guiding and waits for it to settle. Use **Stop flip** to
  interrupt. Review the result and elapsed times on **Mount**. A failure
  or interruption holds new lights across restarts. Check the mount,
  clear the hold with **Mount checked**, then resume the sequence.
- A mount that did not change sides is stopped, and the flip counts as a
  failed frame. A run that is paused or over does not flip, and stops the
  mount where a light would have had to end.
- A frame that fails is tried again five times, over about 9 minutes, and so
  is centring. Then the run pauses and says why. It also pauses if the mount
  stops tracking.
- After a restart the run is there, paused. It goes on when you say so.
- It does not know when dawn comes.

**Plans** come from PSF Guard, which decides what each rig takes. Pair the
rig with it on the Plan page:

1. In PSF Guard, open the rig's setup, then **Plugins**, and generate a
   Director pairing code. It works once, for an hour.
2. In PSF Capture, open **Plan** and give it PSF Guard's address and the
   code.

- The rig tells PSF Guard which camera and filters it has and whether it can
  point by itself. PSF Guard plans for those. It is told again when they
  change.
- The Plan page shows what the rig is to take, how much of it is accepted,
  and what PSF Guard left out and why. It asks for the plan every minute.
- PSF Guard shows the rig under **Rigs › Live**: where it points and what it
  does.
- [**Live access**](docs/live.md) lets a signed-in Guard user open this rig’s
  console from **Rigs › Live**. Install the relay beside Guard, then grant
  **View** or **Operate** under **Setup › Plan**. Access starts off.
- **Start plan** runs one night. At dusk the rig unparks, centres on
  what PSF Guard's planner picks,
  guides, dithers and exposes. At dawn it parks. How it guides, when it
  flips, and what counts as dark are under **Settings**. The flip is off
  until you set it, and the mount then tracks past the meridian until its own
  limits stop it.
- For recurring starts, enable safety monitoring and **Park at dawn**.
  In **Setup → Plan**, choose **Schedule → Enable nightly**. This allows
  unattended mount motion. Check **Next start** on **Run**. Enabling after
  dark schedules the following dusk. A manual start counts for that night.
- **Suspend** and **Cancel schedule** affect future starts. **Resume nightly**
  schedules the next dusk. **Stop** and **Shut down** also suspend nightly
  starts. Changing equipment or safety settings requires review. Re-pairing
  clears the schedule.
- At dusk Capture waits for current Guard time, a valid plan, available
  equipment, a trusted mount position and fresh safety readings. It cannot
  open a roof. Check any waiting reason on **Run**. An outage can delay the
  start until later that night. No missed night is replayed.
- **It waits while it is not safe**, and goes on once it has been safe for a
  while. With nothing that [watches the weather and the
  roof](#watch-the-weather-and-the-roof), it starts only if you say that
  someone stays with the rig, each night anew.
- The rig tells PSF Guard of each frame, and sends it there once uploads are
  turned on in the rig's setup, under **Plugins**.
  To leave bandwidth for the rest of the rig, open **Setup → Plan**.
  Enter a whole number in **Upload limit** (KiB/s) and choose **Set limit**.
  This paces FITS bytes, including the current transfer. The setting survives
  a restart. Choose **No limit** to restore the default.
  **History → Guard · Uploaded** shows when Guard confirmed the saved
  light's checksum and byte count. Retries keep the first confirmation time.
  Grading is separate. A rejected light can still have a confirmed upload.
  To review older local copies, open **Setup → Plan → Local copies**.
  **Keep all** is the default. [Check a removal](docs/recovery.md#local-copies)
  after a restart.
- After rejecting a frame, check **Plan → Refresh**. The pinned Guard
  planner counts rejected lights as pending. The [Guard grading patch](docs/director-matrix.md#test-a-guard-server)
  lets Guard request a replacement when the rejected FITS matches a
  saved capture. Apply it to Guard before importing the frames.
- A clock difference of more than 30 seconds on a status check blocks the
  plan. Check the clocks on both computers and press **Refresh**. A restart
  or outage cannot clear a known mismatch.
- If Guard goes offline, Capture can use its current assignment until it
  expires, up to a day. Frames and receipts wait locally. After handing
  back an assignment, Capture waits for Guard to confirm new work.
- Set a **Moonlight limit** on an exposure template in PSF Guard to skip a
  filter while moonlight costs it too much exposure time. Capture checks the
  cost again before each light. On a rig with a limit, goals of equal
  priority take turns by moonlight: the filter it harms most goes first under
  a dark sky, and the filter it harms least while the Moon is up. **Run**
  explains the choice, for example “Moonlight costs 5.1× for OIII now, over
  its limit of 3.0×. Taking Ha at 2.8×”. The costs are predicted from
  the rig's own earlier frames. They reject no light.
- What fails is tried again until dawn, since clouds pass. The mount stands
  still while it waits for a minute or more.
- **Pause** finishes the current light and opens **Manual**. Take a test
  frame, adjust equipment or use **Focus now**. Manual frames stay outside
  the plan. **Focus next** queues one sweep on the next light's filter.
  Under **Next light**, queue **Recenter**, **Dither** or **Flip**.
  Flip waits for the configured crossing and applies only to that target.
  **Skip target** tries another target once. If none is available, the
  planner waits once and looks again. Use **Remove** or **Cancel skip**
  to withdraw pending work. The queue survives a pause and restart.
  The API accepts `POST /api/v1/director/action` with
  `{"action":"recenter"}` or `{"action":"dither"}`. For `"flip"` and
  `"skip_target"`, include `"target_id"` from `run.target.id`.
  Use `DELETE /api/v1/director/action` to withdraw it.
  **Resume** checks the rig, safety and remaining work. Monitoring, tracking
  limits and dawn shutdown stay active while paused.
- **Stop plan** lets the frame under way finish, and leaves the mount
  where it is. **Stop** ends everything at once, and the plan too.
- **After a crash or a restart** a paused plan stays paused with its focus
  request. With **Resume after restart** on, an active plan can move the
  mount after a minute and successful [restart checks](docs/recovery.md).
  A review leaves it paused. Stop the plan before servicing the rig.
  Verify the mount position if it lost its reference.
  See [starting with the computer](#start-with-the-computer).
- While a plan runs, it owns the camera. A change to the site, horizon or
  meridian limits stops the plan, even offline. Check the rig and restart
  the daemon before using an edited setup. At dawn, an offline rig defers
  the final handoff until PSF Guard reconnects.
- A plan may leave the gain and the offset to the camera. Set those under
  **Settings** on the Plan page. They begin as what the camera is set to.
- The rig keeps its key to PSF Guard in `director.json` in the data folder,
  readable to whoever can read that folder. What it did for the plan is
  beside it, in `plans`. Nothing encrypts what goes to an
  `http://` address on another computer.

### Watch the weather and the roof

The daemon can ask safety monitors and roofs whether the rig may work. The
rules are those of our Field Kit plugin for N.I.N.A. Set them up on the
**Safety** page:

1. Add a safety monitor or a roof, with the address of its Alpaca server,
   such as `http://192.168.1.30:11111`, and its device number.
2. Press **Test source** to see what it says. That counts for nothing yet.
3. Choose what happens when it is not safe: end the frame and wait, stop at
   once, stop and park, or [park and close the roof](#close-the-roof). Then
   save.

Choose **Add limit** to set a threshold. Choose **When unsafe** for
each source. **Test source** checks the reading without changing the
active limits. Save to enable the checks.

| Reading | Limit | Source |
| --- | --- | --- |
| Wind speed, gust | Maximum m/s | Alpaca station |
| Humidity, cloud cover | Maximum % | Alpaca station |
| Rain rate | Maximum mm/h | Alpaca station |
| Low or high temperature | Minimum or maximum °C | Alpaca station |
| Sun altitude | Maximum geometric altitude in degrees | Configured site and clock |
| Free space | Minimum decimal GB | Image folder volume |

Each weather limit queries an [ASCOM Observing Conditions sensor](https://ascom-standards.org/newdocs/observingconditions.html)
and its last update time. A missing value, missing timestamp or stale
reading blocks capture. **Default timing** checks numeric limits every
5 s and expires readings after 30 s, including time spent at the station.
The Sun and disk checks alone leave unattended plans unwatched. The disk
limit is separate from the reserve checked when writing each file.
The Sun limit is an observing cutoff. Use independent physical safeguards.

- An ASCOM driver that is not Alpaca works through
  [ASCOM Remote](https://github.com/ASCOMInitiative/ASCOMRemote), on the
  computer that has the driver.
- **All of them have to be safe.** One that does not answer, or answers
  nonsense, is not safe. One unsafe answer is enough. Safe is believed after
  three such answers in a row and 10 more seconds, so for about a minute
  after each start it is not safe. How often it asks can be set.
- **When it is not safe**, plans wait, and runs with lights pause. Darks go
  on. If the rig was in use, the mount is stopped or parked as well. A mount
  that you left standing is not touched.
- **When it is safe again**, a plan goes on by itself after 5 minutes. A run
  stays paused until you resume it.
- **Under a roof that is not open the mount does not move**, for anyone, not
  even to park. If the roof opens and it is still not safe, it parks then.
  Say so if the telescope fits under the roof wherever it points: then it
  parks right away.
- [Open roof](#open-the-roof) requires an operator. A schedule, restart or retry can never open it.
- **Override** temporarily ignores one source and can allow motion under
  a roof. Check conditions in person first. The warning stays on every
  page until the timer expires or the daemon restarts. Use an operator
  session on the rig console or its trusted local browser. API tokens
  and MCP cannot override a source.
- This is a program on a computer. It helps to keep the rig from rain. It is
  not a safety device, so have a roof that closes by itself.

### Open the roof

**Safety → Settings** offers **Allow opening** for each roof with
**Allow roof closure** enabled. Both start off. Before enabling either,
verify the installation's physical interlocks and independent emergency
stop. Initial verification used a local simulator. See
[attended opening](docs/roof.md) for checks and limits.

1. Pause or end the run. Park every mount and check the weather.
2. On the rig console, choose **Safety → Open roof** under the intended roof.
3. Verify clearance in person. Choose **Confirm open** within 20 seconds.
4. Stay at the roof. Wait for **Open** and check **Safety** before resuming.

### Follow dome

For a dome with built-in telescope following, enable **Allow dome following**
in **Safety → Settings**. With the shutter open and work paused, choose
**Follow dome** on the rig console. Check clearance and confirm. Wait for
**Following**. After a restart, verify the stop at the controller first.
See [Follow dome](docs/roof.md#follow-dome) for setup and recovery.

### Close the roof

The daemon can park the mount and close the roof over it. Nobody has tried it
with a real roof yet: so far there are its tests and ASCOM's simulated dome.
Stay beside the roof the first time.

1. In the roof's settings on the **Safety** page, tick **Allow roof closure**. It is off to begin with.
2. For the safety monitor choose **Stop, park & close roof**. Then save.
3. Press **Drill** under the monitor, then **Run drill**. The rig does all of
   it for real, and the journal says how long it took. Open the roof again
   yourself.

- **The mount comes first.** The roof is told to close only once the mount
  has said for a second that it is parked. From then on no command moves the
  mount, and if it moves all the same, the roof is stopped. If the telescope
  fits under the roof wherever it points, the roof does not wait.
- **It closes** when a source asks for that, at the end of a plan's night if
  the plan parks the mount, when you press **Park & close** or **End night**, and when the daemon dies.
- **End night** ends the plan and all runs, parks, closes any configured roof
  and turns off the coolers. Enable **Warm on shutdown** under **Safety** to
  raise the setpoint in 1 °C increments before switching off. For example,
  `"warm_up":{"to_c":5,"seconds":600}` spreads the changes over ten minutes.
  Stop or an urgent safety action interrupts the warm-up.
- **If something does not work**, every page says what. While the source still
  asks for it, it is tried again and again. A roof stays open over a mount
  that does not park, or that does not know where it points. Go and look then.
- **Stop** stops the roof as well, and it is left to you from then on.
- **If the daemon dies**, its watchdog parks the mount and closes the roof
  after the mount's own minutes, 5 unless you change them. If the daemon was
  closing the roof as it died, it goes on at once. Power for the computer is
  what both of them need.
- A simulated mount never closes a real roof. Tick **Simulated roof only** to
  try it with ASCOM's simulated dome.

**Agents.** The daemon is also an MCP server, so that Claude Code or
another agent can do what the console can: read every device, the journal and
the daemon's log, look at frames, and start, follow and stop the work. Its
address is `/api/mcp`. For a daemon on the same computer, with no accounts:

```sh
claude mcp add --transport http my-rig http://127.0.0.1:7340/api/mcp
```

For a rig elsewhere, the agent needs an API token. Make one on the rig, for
an account it has. The token is shown once:

```sh
psf-capture users token create yourname --label "claude on my laptop" --days 90
claude mcp add --transport http my-rig http://RIG:7340/api/mcp \
  --header "Authorization: Bearer psfc_…"
```

- A token does what its account may, or less with `--role view`, which only
  watches. `users token list` and `revoke` manage them. A new password ends
  an account's tokens.
- Nothing encrypts the connection. Over the internet, use a VPN, an HTTPS
  proxy, or an SSH tunnel: with `ssh -L 7340:127.0.0.1:7340 RIG` running, the
  rig is at `127.0.0.1:7340` on your computer too.
- An agent with the operate role moves the real mount. Watch it, or keep it
  to `--role view`. **Stop** works at any time, whoever started what.
- What takes long goes on by itself. The agent follows it with the `wait` and
  `get_events` tools, which listen to the same events as the console.
- For a program that can only start its MCP servers, `psf-capture mcp --url
  http://RIG:7340 --token-file PATH` is one, and passes everything on to the
  daemon.
- The daemon's options, such as which camera it uses, cannot be changed this
  way, nor can the daemon be started.

The journal is a SQLite database in `--data-dir`, by default a
`psf-capture` folder in the user's local application data. Every command
is written to it before it is sent. The event stream is Server-Sent
Events: a snapshot, then each change; a client that reconnects is sent
what it missed.

| Crate | Holds |
|---|---|
| `capture-types` | Devices, their state, commands, the journal's records, events and health, shared with the console. TypeScript declarations behind the `ts` feature. |
| `capture-device` | The driver trait, the six results of a device call, the owner thread that alone commands each device and has each frame saved, the claim that keeps devices for one operation, focuser backlash compensation, and the rig's event bus. |
| `capture-store` | The journal. |
| `capture-imaging` | Seiza FITS and XISF files, analysis, plate solving and preview workers. |
| `capture-focus` | The autofocus run: what it moves, exposes and reports; and when one starts by itself. |
| `capture-astro` | Coordinates: J2000 to those a mount uses and back, distances, and where to aim to correct an error. Also targets by name. |
| `capture-pointing` | Centering, rotation, polar alignment and pointing surveys. |
| `capture-guide` | Runs Tomoshibi on the guide camera and mount. Saves calibrations and logs. |
| [`capture-tomoshibi`](integrations/tomoshibi-runtime/) | Supplies the RA algorithm to Tomoshibi before guiding starts. |
| `capture-session` | Exposure runs: a list of frames that the daemon takes by itself. |
| `capture-director` | The tie to PSF Guard: pairing, the report of what the rig has, its plan, and carrying that out. |
| `focus-curve` | Focus curve fitting and the rules of the sweep, ported from Hocus Focus. Its licence is MPL-2.0. |
| `capture-driver-regain` | regain's native drivers as devices: mounts, cameras through `regain-core`'s camera session, the ZWO EAF and EFW; and the `regain-device` worker they start. |
| `capture-driver-alpaca` | Network connections and [ImageBytes transfer tests](docs/imagebytes.md). |
| `capture-driver-ascom` | Windows driver hosts and shared ASCOM device controls. |
| `capture-driver-sim` | Simulated devices. |
| `capture-safety` | What watches the weather and the roof: its Alpaca client, the rules by which it is safe, and what is done when it is not. |
| `capture-server` | The Axum API under `/api/v1`, in PSF Guard's response envelope; the event stream; frame previews; the MCP server; accounts and their API tokens; the built console. |
| `psf-capture` | The executable: the daemon and its equipment, its accounts, the mount's watchdog, and the bridge to a daemon's MCP server. |

tomoshibi and PHD2 are under the BSD 3-Clause licence. A binary built from
this repository has their code in it, so whoever passes one on has to add
tomoshibi's `LICENSE`, `NOTICE.md` and `LICENSES`.

regain and tomoshibi are pinned by git revision in the workspace
`Cargo.toml`. The toolchain is PSF Guard's, from `rust-toolchain.toml`.

## Contributing

Find or open a [GitHub issue](https://github.com/theatrus/psf-capture/issues).
Link it in commits and pull requests. Record what you tested and distinguish
simulator results from hardware checks.
