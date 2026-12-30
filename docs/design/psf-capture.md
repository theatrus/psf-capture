# PSF Capture: design record and delivery plan

Draft 5, 2026-12-20. See the **as built** sections for implementation
details and the [work tracker](#work-tracker) for current issues.

**Decisions** came from the project owner. Items marked **Proposed** are this record's
recommendations and are listed again under [Open questions](#open-questions).

## Purpose

PSF Capture runs a telescope. It is a daemon that owns a rig's equipment,
takes the frames PSF Guard plans, and keeps the rig safe when a device, a
driver, the network or the daemon itself fails. On a rig it replaces
N.I.N.A. and the Director plugin. PSF Guard stays the planner, catalog and
grader, and PSF Studio stays the editor.

- **Headless.** The daemon runs as a service with no window. The console is
  a client: closing it, or losing the connection, changes nothing on the rig.
- **Fault tolerant.** Vendor code runs in supervised processes, every
  action is journaled, nothing waits without a deadline, and a restart
  resumes from recorded state.
- **Managed.** PSF Capture runs PSF Guard's Director programs natively, with
  the same shared planning core the N.I.N.A. plugin uses.
- **Operable by hand.** Every device and every operation can be run from the
  console, with the same code automation uses, so a person can test and
  validate the machinery without building a sequence.
- **Built on Seiza and regain.** Seiza supplies solving, star measurement and
  file formats. regain supplies native drivers, mounts included. ASCOM
  COM drivers are the fallback on Windows, and Alpaca reaches devices
  that speak it and devices on another computer.
- **Complete without plugins.** The features people add to N.I.N.A. with
  plugins, autofocus of Hocus Focus's class above all, are first-party
  parts of PSF Capture. So is guiding, which a N.I.N.A. rig gets from
  PHD2 running beside it.

PSF Capture does not plan projects, frame targets, grade frames or process
pictures. PSF Guard and PSF Studio do that, and PSF Capture links to them.

## Decisions

| Subject | Decision |
|---|---|
| Role | The capture companion to PSF Guard: full telescope operation, not a viewer. |
| Shell | Headless daemon with a control panel that can be remote. |
| Reliability | Fault tolerance is a product requirement, not a later hardening pass. |
| Language | A Rust stack. |
| Image science | Use Seiza. Where a Seiza API does not fit, fix it in Seiza. |
| Native drivers | Integrate PulsarFab's regain driver set. |
| Platforms | Windows, Linux and macOS. |
| Standard drivers | Alpaca everywhere. ASCOM COM drivers on Windows. |
| Acquisition | The capture operations of the Director N.I.N.A. plugin, fully managed. |
| Planning | PSF Guard plans. PSF Capture runs its Director plans and has no planner of its own. |
| Manual control | Manual control and overrides to test and validate machinery, without the fragility of N.I.N.A. sequences. |
| Plugins | Inline the key N.I.N.A. plugins, Hocus Focus and its like. Seiza's star code exists but is not tuned for autofocus; tuning it is part of this work. |
| Mounts | regain gains native drivers for ZWO, iOptron, Sky-Watcher and 10Micron mounts. GSServer is the reference to read for Sky-Watcher. |
| Driver order | regain's native drivers first. ASCOM COM drivers on Windows are the fallback. An Alpaca bridge is the fallback for a device on another computer. A rig that needs Windows for a direct connection runs PSF Capture on Windows. |
| Reaching a rig | PSF Guard's Live panel can tunnel in to each rig. |
| Authority | Control and safety stay local to the rig. |
| Guiding | Guiding of PHD2's class is essential. The guider is a Rust port of PHD2's core, and the port is a hard requirement. It is tested on synthetic data in parallel with the rest of the work. |

## Design principles

These follow from the decisions and settle most later choices.

1. **The daemon is the only authority over equipment.** The console, MCP
   clients and PSF Guard send commands. All work runs in the daemon.
2. **One code path.** A manual action and an automated one run the same
   operation. Anything automation can do, a person can start, watch and
   stop.
3. **Journal before acting.** Every operation records its intent before a
   side effect and its outcome after. An outcome is success, failure or
   **uncertain**. Uncertain work is never counted as done and never
   replayed blindly. regain and the Director ledger already work this way.
4. **Nothing waits forever.** Every device call and every step has a
   deadline taken from measured timings, and a missed deadline has a
   defined response.
5. **Vendor code runs out of process.** An SDK or COM driver that hangs or
   crashes is killed and restarted without taking the daemon down.
   AutoPierCam found that a ZWO SDK call can spin forever whatever timeout
   it is given.
6. **Desired state is reconciled.** The daemon keeps what each device
   should be (connected, cooled to -10 °C, tracking) and re-applies it
   after a reconnect, then reads it back.
7. **Safety is local and independent.** Safety never waits for the planner,
   the network or the console. A required source that goes stale counts as
   unsafe.
8. **Save the frame first.** A frame is on disk and recorded before any
   analysis, preview or upload starts.
9. **Explain every decision.** A wait, a skip or a switch shows its reason
   and the limit that caused it. The console never shows a bare "Working".
10. **Everything has a simulator.** Each device class has a simulator with
    fault injection, and a whole night can run in accelerated time in CI.

## How PSF Capture fits with the other products

| Product | Owns | Relation to PSF Capture |
|---|---|---|
| PSF Guard | Projects, plans, framing, rig profiles, allocation, the catalog, grading, stacks and the fleet view (**Rigs › Live**). | PSF Capture pairs with it as a Director client: it pulls a program, checks in captures, reports status and uploads frames. |
| Director shared core | Which goal to shoot next and why. | Linked as a Rust crate. No sidecar and no FFI. |
| Director N.I.N.A. plugin | Running a program through N.I.N.A. | Stays supported for N.I.N.A. rigs. PSF Capture is a second execution backend for the same contract. |
| PSF Guard Sync plugin | Moving Target Scheduler rows and images for N.I.N.A. rigs. | Not used on a PSF Capture rig. PSF Capture delivers its own frames and status. |
| Seiza | Plate solving, star measurement, FITS and XISF, stretching, stacking. | Consumed as published crates, at or just ahead of the versions PSF Guard uses. |
| regain | Vendor drivers, each device in a supervised worker process. | The native device backend, embedded as a library. It gains mount drivers as part of this work. |
| nina-field-kit | Safety, cloud and focus add-ons for N.I.N.A. rigs, and a design for mount recovery. | Its rules and defaults become built-in parts of PSF Capture, and its fault suite is the model for the tests. |
| PHD2 | Guiding, beside N.I.N.A. | The source of PSF Capture's guider, which is a Rust port of PHD2's guiding engine. PHD2 itself stays usable as a comparison guider, driven over its event server. |
| PSF Studio | Editing a picture. | Unchanged. The console can link a frame or stack to it. |

The Director design record keeps the shared core independent "so another
backend can implement the contract later". PSF Capture is that backend.

## Architecture

### Processes

```text
   browsers, phones        PSF Guard                MCP clients
          │                (program, check-in,           │
          │ HTTPS + WS      status, uploads, tunnel)     │
          ▼                     ▲                        ▼
┌──────────────────────────────────────────────────────────────────────┐
│ psf-capture daemon, one per rig                                      │
│                                                                      │
│  API and console assets      session executor (Director shared core) │
│  operations engine           safety supervisor                       │
│  rig state and event bus     journal (SQLite) and image store        │
│  guider (ported from PHD2)                                           │
└───┬───────────────┬────────────────┬───────────────┬─────────────┬───┘
    │ pipes         │ pipes          │ HTTP          │ JSON-RPC    │ pipes
┌───▼────────┐ ┌────▼────────┐ ┌─────▼──────┐ ┌──────▼─────┐ ┌─────▼─────┐
│ regain     │ │ ASCOM COM   │ │ Alpaca     │ │ PHD2       │ │ analysis  │
│ workers    │ │ host        │ │ devices    │ │ optional,  │ │ worker    │
│ vendor SDK │ │ Windows     │ │ any OS     │ │ comparison │ │ Seiza     │
└────────────┘ └─────────────┘ └────────────┘ └────────────┘ └───────────┘

   watchdog: a small separate process that runs the rig's emergency
   routine when the daemon stays down
```

- **Daemon.** One per rig. The operating system's service manager starts
  and restarts it (a Windows task, a systemd unit, a launchd job; see
  [how](#starting-with-the-computer-as-built)). It
  holds no state that is not also in the journal. A Windows rig with COM
  drivers starts it at sign-in instead; see
  [ASCOM COM drivers](#ascom-com-drivers).
- **Driver processes.** Vendor SDKs and COM drivers never load into the
  daemon. regain already runs one worker process per device and replaces a
  worker that hangs. The ASCOM COM host follows the same rule on Windows.
  These processes end with the daemon, so a daemon restart opens fresh
  device sessions and re-applies desired state.
- **Alpaca devices** are reached over HTTP from the daemon. A device that
  stops answering times out; no vendor code is loaded.
- **Analysis worker.** Star measurement, solving and previews run in a
  worker process, so a large frame or a solver fault cannot stall or kill
  the capture loop. The boundary is a trait, and tests run it in process.
- **Watchdog.** See [Safety](#safety).

All of these are one executable with subcommands (`psf-capture run`,
`psf-capture host ascom`, `psf-capture worker`, `psf-capture watchdog`), so
an installation has one version of everything.

### Workspace layout

One Cargo workspace, Rust 2024, on the toolchain PSF Guard pins. Crates are
layered so that a lower one cannot import a higher one: devices know
nothing of operations, operations nothing of the session, and nothing
below the server knows about HTTP. PSF Guard had to move its modules below
the server into a crate after the fact; PSF Capture starts with the layers.

| Crate | Holds |
|---|---|
| `capture-types` | Rig state, commands, events and operation schemas. Derives the console's TypeScript types with `ts-rs` behind a `ts` feature, checked by a drift test as PSF Guard does. |
| `capture-device` | Device-class traits, capabilities, the result model, desired state and the per-device supervisor. |
| `capture-driver-sim` | Simulated devices with fault injection and a synthetic sky. Its guide camera draws frames with tomoshibi's synthetic crate. |
| `capture-driver-regain` | Adapter from regain's sessions, accessory workers and mount drivers to the device traits. |
| `capture-driver-alpaca` | Alpaca client devices and discovery. |
| `capture-driver-ascom` | The Windows COM host and its client. |
| `capture-guider-phd2` | A client of PHD2's event server, for comparison nights. |
| `capture-astro` | Time, Earth orientation, coordinate transforms, refraction, twilight and horizons, at pointing accuracy. |
| `capture-ops` | The operations engine, claims, the built-in operations and routines. |
| `capture-focus` | The autofocus run on the rig, and its report. |
| `capture-pointing` | Centring a target on the rig, and its report. |
| `capture-guide` | Guiding: tomoshibi's session on the rig's guide camera and mount, its calibrations and logs. |
| `focus-curve` | Curve fitting and the rules of the sweep, ported from Hocus Focus under MPL-2.0. No device code. |
| `capture-imaging` | File writing, headers, the analysis worker, previews and the upload queue. |
| `capture-safety` | The safety supervisor, its sources, and closing the roof. The watchdog that does the same without the daemon is in the executable. |
| `capture-session` | The session executor on the Director shared core and ledger, the Director client, and ad hoc runs. |
| `capture-store` | The journal and configuration. |
| `capture-server` | The Axum API, the event stream, MCP, the embedded console and the tunnel client. |
| `psf-capture` | The executable and its subcommands. |
| `console/` | The React console. |

Shared code:

- **tomoshibi**, the guider, from its own repository
  (`theatrus/tomoshibi`, decided): a Rust port of PHD2's guiding
  engine. It opens no device and reads no clock; frames, pulse results
  and the time are inputs. See [Guiding](#guiding).
- **Seiza** dependencies are pinned in `[workspace.dependencies]`.
  [CI checks](../../tools/check_seiza.py) the version, source and checksum
  of every Seiza package in Capture's lockfile against the lockfile at
  the exact PSF Guard revision used by the Director.
- **Director** uses `psf-guard-director-core` pinned to Git and a
  [local copy](../../integrations/director-ledger) of the corresponding
  execution ledger with one-decision deferral.
- **regain** drivers use a shared Git revision. Camera protocols live
  in regain and Capture's ASCOM and INDI bridges. Seiza handles the files.
- **Astronomy.** `capture-astro` builds on `sofars`, which the Director core
  already uses, and reuses the core's visibility, night and Moon code where
  it applies. [Earth rotation](../mount-drivers.md#earth-rotation) uses
  the daily USNO file for UT1 and pole motion. This affects local
  calculations only. See [Mount drivers in regain](#mount-drivers-in-regain).

### Devices and drivers

Device classes: camera, mount, focuser, filter wheel, rotator, dome or
roof, safety monitor, weather, switch and power, cover and flat panel. A
rig can have two cameras, one imaging and one guiding. The guider is a
part of the daemon and not a device; see [Guiding](#guiding).

regain deliberately has no universal device trait; it shares code between
vendors instead. PSF Capture's traits therefore live in PSF Capture and
describe what operations need, not the union of every driver. Each trait is
small and capability-based: a camera reports whether it can cool, bin,
subframe or abort, and the console and the operations read that report.
Vendor controls that fit no trait, such as a ZWO camera's USB traffic
setting, pass through as named properties on the device panel.

Every device call returns one of six results, and callers handle each:

| Result | Meaning | What the caller may do |
|---|---|---|
| Done | The device confirmed it. | Continue. |
| Rejected | The device refused; nothing changed. | Fix the request. |
| Failed | The device reported an error. | Retry within the budget. |
| Aborted | An abort ended it, or refused it before it started, and the device has stopped. | Nothing. Someone wanted this; never retry it. |
| Lost | The device or its process is gone. | Wait for the supervisor to reconnect. |
| Uncertain | The command was sent; the result is unknown. | Read the device's state back. Never resend blindly. |

| Backend | Platforms | Devices | How |
|---|---|---|---|
| regain | Windows, Linux, macOS; x64 and ARM64 | ZWO cameras through the SDK or Direct USB, QHY600M (Windows), ZWO EFW, EAF and CAA, QHYCFW3, Pegasus FocusCube3 and Falcon, Deep Sky Dad flat panel, Wanderer ETA; ZWO, iOptron, Sky-Watcher and 10Micron mounts as their drivers arrive | Embed `regain-core`, as AutoPierCam does. regain keeps its worker process per device and its recovery ladder. |
| ASCOM COM | Windows | Any installed COM driver | `psf-capture host ascom`, a supervised process per driver. See [ASCOM COM drivers](#ascom-com-drivers). |
| Alpaca | All | Devices that speak Alpaca themselves, such as PulsarFab's Wi-Fi devices, and devices on another computer behind a bridge such as ASCOM Remote | The `ascom-alpaca` crate's client in the daemon. A device is found by discovery or by a typed address, because discovery is lossy. See [Alpaca](#alpaca). |
| Simulators | All | Every class | In process, with fault injection. |
| PHD2 (comparison) | All | Guiding | PHD2's event server. PHD2 opens the guide camera and the mount itself, so it needs its own way to a device that a regain driver owns; see [Guiding](#guiding). The built-in guider is not a backend: it uses the cameras and mounts in the rows above. |
| [INDI](../indi.md) | All | Cameras, wheels, focusers and mounts | Capture's INDI client connects to a configured server. |

The order is decided. A device uses its regain driver when one exists. On
Windows, an ASCOM COM driver is the fallback. An Alpaca bridge is the
fallback for a device attached to another computer. A device that speaks
Alpaca itself is not a fallback; Alpaca is its native route. A rig whose
devices need Windows for a direct connection runs PSF Capture on Windows.

regain had no mount drivers when this record began. It gains them for
four families; see [Mount drivers in regain](#mount-drivers-in-regain).

Control and safety stay local (decided). The daemon runs on the computer
the rig's devices connect to. Every control loop and every safety
response runs there, and none waits for PSF Guard, the tunnel or the
console. A device behind a bridge on another computer is the one part of
a rig that depends on a second computer and the network between them.
[Rig check](../../README.md#check-a-running-rig) marks direct network links and remote bridges. `psf-capture doctor`
warns for a remote mount bridge, roof or enabled safety source.

The per-device supervisor applies regain's rules to every backend:

- One owner task per device is the only code that commands it.
- An abort overtakes the command that is running and refuses the ones
  queued ahead of it. A command sent after the abort runs as usual.
- Desired and acknowledged settings are kept apart. After a reconnect the
  supervisor restores the desired settings and reads them back.
- A cancel never spends retry budget. An uncertain write is never replayed.
- An uncertain motion command blocks further motion on that device until
  its state has been read back. A connected flag is not proof that the
  device answers, and a success reply is not proof that it moved.
- The driver layer does not retake a long exposure. regain retakes only
  exposures of 30 s or less by default; above that the session decides,
  because a retake spends the program's attempt budget.
- A device that exhausts its budget is marked failed, reconnects in the
  background at a bounded rate, and blocks only the operations that claim
  it.

Frames arrive as 16-bit little-endian pixels with the driver's timing
estimate. A regain frame crosses one pipe, from the worker into the
camera session, and reaches the driver as shared bytes. The COM
host sends raw pixels over its pipe, not a COM array. Alpaca uses
ImageBytes.

#### Alpaca

- **Crate.** `ascom-alpaca` covers all ten device types as client and
  server, on tokio, with the axum and reqwest versions PSF Guard uses. It
  is still a 1.0 beta (beta.10, January 2026), and fixes for macOS and
  ImageBytes are on its main branch only, so pin a revision.
- **Images.** Require ImageBytes. Alpaca's JSON image transfer takes tens
  of seconds for a 24 MP frame. The crate holds an image as 32-bit
  integers, about 244 MB for a 61 MP frame, where the sensor data is
  16-bit. The Phase 0 spike measures this and decides whether to change
  the crate or read ImageBytes directly.
- **No blind retries.** Alpaca's transaction IDs are for logs, not for
  repeating a request safely, and the specification forbids retries
  between modules. A PUT with no answer is uncertain: read the state back.
- **Old and new devices.** Platform 7 devices connect asynchronously and
  report a `DeviceState` whose fields are all optional. Older devices
  need the `Connected` property. The adapter handles both.
- **Reading replies.** nina-field-kit audited this against live devices.
  Accept a reply that omits `ErrorNumber` and `ErrorMessage`, as the
  ASCOM library does; one observatory's safety endpoint omits them. Never
  accept a value that arrives beside an explicit error. Invalid chunk
  framing and invalid UTF-8 are faults, not transient errors.

#### ASCOM COM drivers

ASCOM COM is the fallback on Windows for a device regain does not drive
(decided). PSF Capture loads the driver itself, on the rig's own computer.

- **The host.** `psf-capture host ascom` loads one driver per process,
  with an apartment thread that owns the driver and pumps its messages.
  Calls reach that thread over a channel, and pixels return over a pipe.
  A 32-bit build of the host loads 32-bit in-process drivers. A driver
  that hangs is killed alone. No maintained Rust crate calls ASCOM COM
  drivers, so this code is ours. AstraLite, another Rust capture program,
  calls COM the same way. nina-field-kit calls ASCOM safety drivers in
  process and records the limit of that: a timeout bounds the caller,
  not the COM call, and a hung driver blocks its own replacement. A
  process per driver removes the limit.
- **Bridges are for another computer.** ASCOM Remote ships with ASCOM
  Platform 7 and presents installed COM drivers as Alpaca devices, in 32
  or 64 bit, with ImageBytes. It is the remote fallback: a device on a
  second computer is reached through a bridge there. A bridge on the
  rig's own computer also works, because it is only an Alpaca device, and
  it is how bench work can start before the host is finished.

COM drivers shape how PSF Capture is installed on Windows.
Many drivers are programs with windows of their own, and their setup
dialogs are modal. Started from a service, they run where nobody can see
or dismiss them. On a Windows rig with COM drivers, PSF Capture therefore
starts at sign-in in the user's session, as N.I.N.A. does. The service
installation is for rigs with only regain and Alpaca devices.

#### Mount drivers in regain

regain gains native drivers for four mount families (decided): ZWO AM
mounts, iOptron, Sky-Watcher and 10Micron. The work is in the regain
repository. PSF Capture is its first user, and regain's N.I.N.A. plugin
and Alpaca server can use the same drivers. A rig with one of these
mounts then needs no GSServer, EQMOD or vendor ASCOM driver, and can run
on Linux and macOS.

The four differ most in how much of the mount's thinking the driver does.

| Family | Link | Protocol source | What the driver does |
|---|---|---|---|
| ZWO AM3, AM5, AM5N, AM7 | USB serial at 9600 baud. Wi-Fi through the hand controller, TCP port 4030. | ZWO's "Mount Serial Communication Protocol" V2.1 (2026). It was not found on ZWO's site; the INDIGO project's repository carries it. It names the AM3 and AM5. The AM7 is assumed to share it. | A thin driver. The mount points, tracks, flips and enforces its limits. |
| iOptron | Serial at 9600 or 115200 baud. Wi-Fi on TCP port 8899. Ethernet on some models. | Four RS-232 command documents on iOptron's site, which say the commands may be used to write your own programs: V1.4 (2013), V2.5, V3.10 (2021) and a special mode for alt-azimuth mounts. | A thin driver in three dialects, chosen by model code and firmware date. The mount points, tracks and can flip by itself. |
| Sky-Watcher | Serial at 9600 baud through the hand-controller port, or 115200 on a mount's own USB port. Wi-Fi, UDP port 11880. | Sky-Watcher's "Motor Controller Command Set". GSServer shows the behaviour. | The whole mount computer. The motor controller knows only axis steps. |
| 10Micron | TCP ports 3490 and 3492; RS-232. | "Mount Command Protocol" 2.15.1 (2017), read from a mirror. 10Micron serves its documents only after sign-in. A 3.1 version exists and was not seen. | A thin driver over the most capable mount: its own pointing model, refraction, dual-axis tracking and limits. The driver adds model building. |

Neither ZWO's nor iOptron's documents state the coordinate epoch. Each
driver's bench checklist settles it against plate solves.

**What regain needs before any mount.** regain was built for cameras and
accessories, and mounts strain four of its parts.

- **Network links.** regain's transport crate has serial links only. The
  mounts need TCP (ZWO, iOptron, 10Micron) and UDP (Sky-Watcher Wi-Fi),
  under the same deadline and frame-size rules.
- **A motion model for a device that never stops.** A regain accessory
  has one target, one deadline and a moving flag. A mount tracks, slews,
  guides, parks and homes, and a guide pulse runs while it tracks.
- **Time, site and coordinates.** regain has none. Sky-Watcher needs
  sidereal time, and 10Micron needs J2000 converted to apparent
  coordinates. **Proposed:** one small shared crate, `regain-mount`,
  holds the angle, site and time types, that math on `sofars`, and the
  `:…#` framing three of the four use. `capture-astro` uses the same
  crate, so the daemon and a driver cannot disagree about where the
  mount points. regain keeps its rule of no universal device trait: the
  mount trait stays in `capture-device`. By regain's vendor rule the ZWO
  driver is a module in `regain-zwo`, and the others are new crates:
  `regain-ioptron`, `regain-skywatcher` and `regain-10micron`.
- **What a lost session means.** An accessory worker halts its device
  when its parent goes away. A mount with limits of its own can keep
  tracking; a Sky-Watcher cannot. **Proposed:** every mount worker stops
  slews and pulses when its parent goes away, and a Sky-Watcher worker
  also stops tracking. Each driver also has a stand-alone stop (open the
  link, stop both axes, exit) that PSF Capture's watchdog runs when the
  daemon is down, because regain kills a worker with its parent.

**Rules every mount driver follows.** Most come from nina-field-kit's
design notes. They were written after a night, 2026-09-13, when an ASI
Mount's serial port closed during guiding and the vendor driver
reconnected by itself. The mount then reported tracking off at
declination +90° for 39 minutes, and after homing reported at home and
slewing together for over an hour.

- One owner. A driver never opens a second connection on a serial link.
- Position trust is a state: trusted or suspect. It becomes suspect after
  a reconnect the driver did not ask for, a power loss, state that
  contradicts itself (at home and slewing, parked and tracking), or a
  motion command that timed out.
- A suspect mount is not synced, and is not parked from a position that
  is only believed. Park is not a substitute for finding home.
- Recovery goes to the planned target, never to coordinates the mount
  reported. For ASCOM and INDI, the [position check](../recovery.md#mount-reference)
  follows the exact connection across restarts and setup changes. Stop
  tracking, check the physical position and confirm after three consistent
  readings. Confirmation reads the controller again without changing it.
  The watchdog checks this record and the home record before using park.
- [Native position memory and controller setup](../mount-drivers.md#mount-memory)
  belong to a single connection. The daemon and watchdog keep stop
  commands available through a failed site or time setup. An unconfirmed
  change blocks recovery motion and park until a successful idle setup.
- Mount health is healthy, unhealthy or unknown, from three samples a
  second apart. Unknown is not treated as either of the others.
- A sync comes only from a solve, within a bound. **Center** corrects by
  an offset slew by default and syncs only where the mount's settings
  allow it.
- A command that returns nothing is confirmed by reading the state back.
  Each of the four protocols has such commands, stop and guide pulses
  among them.
- The driver enforces a limit wherever the mount does not.

The mount trait reports what a mount can do, and operations read it: own
limits, own pointing model, find home, force a pier side, pulse guiding,
custom tracking rates, stall reporting, power on and off.

**ZWO AM.**

- Set time and site first, or the mount refuses a goto. The time zone's
  sign is inverted and longitude is positive to the west.
- The status flags report a stalled RA or Dec motor and low voltage.
  Neither open-source driver reads them; this one does.
- A guide pulse is at most 3,000 ms, has one rate for both axes, acts
  only while the mount tracks, and does not show in the status, so the
  driver times it.
- Each sync adds an alignment point that only a clear command removes.
- Firmware 1.8.8 changed where the default park position is. The driver
  reads the park state and never assumes where park is.
- A change between equatorial and alt-azimuth mode needs a restart.

**iOptron.**

- Three dialects with different units: V3.10 for the CEM120, CEM70,
  GEM28, CEM26, and the GEM45 and CEM40 from firmware 210101; V2.5 for
  the iEQ30 Pro, CEM25, earlier CEM40, and the CEM60 and iEQ45 Pro
  before firmware 171001; V1.4 for the iEQ45, iEQ30, ZEQ25 and SmartEQ.
  V3.10 does not name the HAE, HEM or HAZ mounts; the open-source
  drivers map their model codes to it. **Proposed:** V3 first, V2.5
  next, V1.4 only if a rig needs it.
- The mount can flip by itself. The driver sets it to stop at its
  meridian limit, so a flip happens only as PSF Capture's operation.
- A parked mount unparks at its next power-on, so park is not trusted
  across a power cycle. Some firmware goes on reporting a slew after it
  has parked; INDI's driver infers park from stillness.
- The protocol reports no stall or fault. A stall shows only as a
  position that stops changing, or in a solve.
- On mounts with encoders, one setting discards RA guide pulses. The
  driver reads it and reports it.

**Sky-Watcher.**

- The driver computes everything: steps to angles from the counts the
  mount reports, hour angle, declination and pier side from the two axes,
  right ascension from sidereal time, tracking as a step period, a goto
  as a fast slew and then precision passes, guide pulses as a changed RA
  rate and short Dec moves, park and home as stored axis positions,
  every limit, and the flip.
- There are two command sets, the newer one on recent firmware, with
  exceptions by model. GSServer's table lists 73 models.
- The mount has no limits of its own, and GSServer's manual says that by
  default its limits "will not stop the mount". In this driver a limit
  always stops the axis.
- The mount loses its position when it loses power, and a mount moved by
  hand while off is not detected. After power-on the position is suspect
  until home sensors, where fitted, or a solve confirm it.
- GSServer's issues record the hazards. A step period of zero ran RA at
  full speed while the driver reported idle. A mode command sent to a
  moving axis is refused. A reply names no axis, so a late reply can be
  taken for another's. The driver refuses a period below the minimum,
  confirms the axis state after each rate change, and discards a reply
  that arrives after its deadline.
- It is the largest of the four. GSServer's protocol layer is about
  3,600 lines of code and its mount logic about 10,700.
- First: equatorial mounts, both command sets, tracking, goto, guide
  pulses, park, home, limits, pier side, the flip and restoring position
  at connect. Later: alt-azimuth mode, PEC, auto-home, an alignment
  model, encoders and the camera trigger port.
- **Licence.** GSServer is GPL version 3 or later, and regain is
  Apache-2.0. Code translated from GSServer could not ship under regain's
  licence, so nothing is ported. The driver is written from Sky-Watcher's
  command set, and GSServer is read for behaviour, model quirks and
  hazards. regain already works this way with vendor code: it inspects
  and does not copy.

**10Micron.**

- Precision is set after every connect, because it belongs to the
  connection and starts low. One poll command returns position, pier
  side, time and status.
- Replies come in three classes: nothing, one bare character, or text
  ending in `#`. The goto command answers a bare `0` on success and text
  on failure.
- The mount takes apparent coordinates of date and applies refraction
  itself. The driver converts from J2000 and supplies pressure and
  temperature from the rig's weather source.
- A plain sync shifts the whole pointing model. The driver never syncs a
  mount that holds a model.
- The mount switches on by Wake-on-LAN and off by a command, so
  **Start up** and **Shut down** can power it.
- The mount needs current Earth-orientation data and reports when its
  copy expires. Protocol 2.15.1 has no command to load it; 10Micron's
  updater program is reported to do that. The console warns before the
  expiry.
- Up to ten clients can connect to each port, so the link cannot enforce
  one owner. The driver watches for motion it did not command.
- Firmware differences need a table: a pier-side query reversed in the
  southern hemisphere on older firmware, and a tracking-rate reply that
  differs from the document on 3.1.16.
- **Model building** is a commissioning run. Capture currently tests a candidate offline. The proposed mount transaction starts a new alignment,
  adds each point (the mount's coordinates and pier side, the solved
  coordinates, the sidereal time), finishes, and reads back the model's
  RMS error, polar error and each point's error. It can drop the worst
  points and saves the model by name. MountWizzard4 limits a model to
  100 points. This replaces the N.I.N.A. 10Micron plugin and
  MountWizzard4's model builder on a PSF Capture rig.

**Guiding through a native mount.** PSF Capture's own guider sends its
pulses through the mount's driver, inside the daemon, so guiding needs
no second program on the mount's link; see [Guiding](#guiding). A
program outside the daemon is another matter. A native driver holds the
mount's serial link, so PHD2 or a planetarium cannot open the mount
itself. regain's Alpaca server publishes cameras, focusers, filter
wheels, rotators and covers today, and no telescope. **Proposed:** it
gains the Telescope type, with pulse guiding, so that an outside program
reaches the mount there, on the rig's own computer. This is no longer
on the path to guiding. It serves comparison nights with PHD2 on a
regain mount, and other programs. On Windows PHD2 reaches Alpaca through
the ASCOM Platform. PHD2's master branch also has its own Alpaca client
for mounts and cameras on every platform, labelled experimental.

**Order (Proposed),** following the order the owner listed the mounts:

1. The shared ground above, with wire-level simulators that follow
   nina-field-kit's fault server.
2. ZWO AM. It is the thinnest, it goes in an existing crate, and it is
   the mount the field failure came from.
3. iOptron V3, then V2.5.
4. Sky-Watcher, equatorial. It starts beside the others because it is
   the longest.
5. 10Micron, then its model building.

**Acceptance** follows regain's practice of evidence per device.
Simulator tests run in CI. A trace is recorded from the real mount. A
bench checklist covers connect, slew, track, guide pulses measured
against solves, park, home, a pulled cable, a power cycle and a second
program on the link. Then nights on the sky. A driver is experimental
until its checklist has evidence.

### Rig state, events and the journal

- **Rig state** is one versioned tree: each device's observed and desired
  state, the running operations, the session, safety, and the latest frame.
  Every change raises the version and is published on an event bus.
  Clients receive a snapshot, then changes.
- **The journal** is a SQLite database in WAL mode beside the rig's
  configuration. It holds operations and their steps, captures and their
  files, autofocus runs, commissioning results, safety transitions and a
  bounded event history. It is the record a restart reads and the record
  the console's history pages show. The Director ledger stays its own
  file, owned by the ledger crate.
- **Configuration** is a TOML file per rig: devices and their backends,
  optics, site, limits, policies and file naming. The console edits it
  through the API; a change is validated, written atomically and takes
  effect at a stated point, not silently mid-operation.
- **Time** is an explicit input to scheduling and to simulation, as it is
  in the Director shared core. The daemon checks the system clock against
  a second source before it allows automation, because a wrong clock
  breaks pointing, meridian timing and twilight.

### Operations

An operation is the unit of work: **Slew**, **Center**, **Autofocus**,
**Expose**, **Dither**, **Meridian flip**, **Park**. Manual actions, the
session executor, routines and the safety supervisor all start operations,
and nothing else moves equipment.

Each operation has:

- **Parameters** with a typed schema. The console builds its form from the
  schema, and the API and MCP validate against it. PSF Studio and PSF
  Guard already share one control schema this way.
- **Claims**: the devices it needs, exclusively or for reading. Two
  operations that claim the same device exclusively do not run together.
- **Preconditions**: what must hold before it starts, such as mount
  unparked, safe, camera idle. A refused operation says which one failed.
- **Steps**, each with a deadline, progress, and a cancel path.
- **A plan**: the steps, claims and expected duration, available without
  running anything. This is the console's dry run.
- **An outcome**: success, failure or uncertain, with the measurements it
  produced (a focus curve, a centering error in arcseconds, a settle time).
  Measured durations feed PSF Guard's per-rig step times.

Who started an operation sets its priority: safety, then the operator, then
the session. An operator action that needs a device the session holds
either waits for the next boundary or interrupts, and the console asks
which.

First operations, by phase (see [Delivery phases](#delivery-phases)):

| Operation | Claims | Phase |
|---|---|---|
| Connect, Disconnect, Apply desired state | the device | 1 |
| Expose, Loop, Abort exposure | camera | 1 |
| Cool, Warm | camera | 1 |
| Move focuser, Change filter, Rotate | focuser, wheel, rotator | 1 |
| Slew, Jog, Stop, Park, Unpark, Home, Set tracking | mount | 1 |
| Guide pulse, by hand | mount | 1 |
| Solve frame | none (reads a frame) | 1 |
| Center (solve, correct, repeat; with rotation) | mount, camera, rotator | 2 |
| Autofocus | focuser, camera, wheel | 2 |
| Calibrate guider | guide camera, mount | 2 |
| Start guiding, Stop guiding, Dither and settle | guide camera, mount (pulses only) | 2 |
| Meridian flip | mount, camera, guide camera | 2 |
| Start up, Shut down | all | 2 |
| Take flats (panel or sky), Take darks | camera, wheel, cover | 3 |
| Open roof, Close roof, Follow dome | dome | 4 |
| Three-point polar alignment | mount, camera | 2 |

### Safety

The safety supervisor is a task of its own with the highest priority. It
does not go through the session or the planner.

- **Sources.** Safety monitor devices, weather limits, Sun altitude,
  altitude, horizon and meridian limits, roof state, power state, free disk
  space, clock agreement, and the presence of every device the rig marks as
  required.
- **Safe is evidence with an age.** These rules and defaults come from
  nina-field-kit's safety monitor, which was built to ride out a
  communication fault without ever treating an unsafe reading as one:
  - Every enabled source is required. There is no quorum.
  - Start-up, no sources, a disconnect, a settings change and a resume
    from sleep are unsafe, and they clear the history.
  - A source is polled every 30 s with a 1 s timeout. Safe evidence older
    than 90 s is unsafe. The age runs from the start of the last request
    that returned safe, and a timer of its own checks it, so it expires
    while a driver call hangs. A configuration whose poll interval plus
    timeout reaches the age limit is refused.
  - One valid unsafe reading withdraws safe at once and is never retried.
    A failed request is retried within a bound: three attempts a cycle,
    three failed cycles. A permanent fault withdraws safe at once: a
    malformed reply, a refused sign-in, a certificate error.
  - Returning to safe is slower: three safe readings in a row, then a
    10 s hold. One failed attempt restarts the count.
  - A reply that arrives after its request timed out is discarded, and
    no second request overlaps a hung one.
  - A source shared with other clients, such as an observatory's safety
    endpoint, is never sent a disconnect.
- **Responses** are a short fixed ladder: **Hold** (finish the exposure,
  start nothing new), **Stop** (abort the exposure, stop guiding and
  tracking), **Park**, **Close**, **Shut down**. The rig's configuration
  maps each source to a response. Returning to safe resumes work only
  after a set dwell time.
- **Roof and mount order.** A rig states whether the roof clears the
  telescope in any position. If it does not, closing waits for a confirmed
  park. The Director plugin only reads the enclosure today and never
  commands it; PSF Capture is the local authority, so it does. A mount
  whose position is suspect cannot give a confirmed park. **Proposed:**
  it finds home first where it can. Where it cannot, the routine stops
  the mount, closes only if the roof clears the telescope, and alerts.
- **Overrides** are per source, time-limited, logged, shown in a banner on
  every page, and never survive a restart. A rig with no safety source
  needs an explicit attended-operation choice each night, as Director
  requires today.
- **Watchdog.** A separate small process holds the rig's emergency routine
  (park, confirm, close). The daemon renews a lease with it. If the lease
  lapses and the daemon does not come back within the configured time, the
  watchdog runs the routine through the simplest path to each device. A
  hardware watchdog on a PulsarFab power controller can back this later.
  [It exists](#the-mounts-watchdog-as-built), but not on another computer.

#### Safety as built

`capture-safety` watches safety monitors and roofs, and stops or parks the
mount. Its rules are nina-field-kit's, ported with its tests' cases.

- **Sources** include Alpaca devices `safetymonitor` and `dome` for its
  shutter. Only an open shutter is safe. Each source has a name, an address,
  a response, and the timing above unless it is given its own. A roof is
  asked every 5 s and its answer holds for 30 s. ASCOM COM drivers are
  reached through ASCOM Remote, so the daemon loads none. An address is
  asked directly, never through a proxy, and a redirect is a fault.
- **Settings** are in `safety.json` in the data folder. A file that cannot be
  read is unsafe and keeps the mount still until someone sets it anew. Who
  may configure the rig sees and sets the addresses, and can try a source
  out before it counts. Who may only look sees what each one says.
- **The verdict** is one of four: nothing watches; safe; safe but still
  settling, for the dwell time; or unsafe, with each reason. The dwell time
  is 5 minutes, and is not needed at the start.
- **What it stops.** The supervisor acts on a rig in use: a mount that tracks
  or slews, a camera that takes a light, a plan or a run with lights under
  way. A rig that rests is left as it is. Hold does nothing by itself; plans
  and runs wait at the end of their frame. It acts once for each time that it
  gets unsafe, or again if a source with a stronger response joins.
- **A park that fails** is tried up to five times, with waits. Before each
  the mount is stopped and its tracking ended.
- **The roof before the mount.** Under a roof that is not confirmed open, the
  mount's owner refuses each command that moves it, whoever sent it, unless
  the rig says that the telescope fits under the roof. Stopping and ending
  the tracking are always allowed. A park that has to wait for the roof comes
  once the roof is open, if it is still unsafe. This is the "suspect mount"
  proposal's cautious half: nothing moves, and the console says why.
- **Plans** wait while it is unsafe and through the dwell time, then recover
  what the supervisor stopped: unpark, centre, guide. A stop by a person
  still ends the plan. A plan resumed after a restart waits for safe too. The
  planner's *conditions are safe* is this verdict. With no source, a person
  has to say each night that someone stays with the rig, and that is kept
  over a restart.
- **At dawn** under a shut roof a plan ends the tracking and does not park.
- **Exposure runs** with lights are refused and paused while it is unsafe,
  and stay paused. Darks, fixed flats and bias frames go on. Automatic
  flat steps wait for safety. Numeric limits also gate manual sky frames.
- **Overrides** are for one source, for up to 12 hours, by who may operate the
  rig. They are in the journal and on every page, and end with the daemon.
  Agents have no tool for them.
- **[Follow dome](../roof.md#follow-dome)** uses an opt-in Alpaca controller
  with built-in telescope following. The rig console requires safe weather,
  an open shutter, an idle mount and a one-use confirmation. A journal entry
  precedes the request. After interruption the operator verifies the stop
  on the original controller before work can resume. Loopback tested.
- **A computer that slept** or whose clock jumped starts from unknown.
- **Tried** in tests, and with the daemon on the simulated rig, against
  stand-ins for an Alpaca server and against ASCOM's own simulated monitor
  and dome (Platform 7.1). No real monitor or roof has been asked.
- **Numeric limits.** Observing Conditions, Sun altitude and free space
  use the same local supervisor. The sample age includes the instrument's
  own time since update. A stale, missing or invalid sample withdraws
  permission immediately. A changed threshold needs fresh evidence.
  The Sun and disk sources cannot make an unwatched plan attended.
- **Cloud hold** watches image quality separately in a targeted run or a
  managed plan. It cannot grant permission to move or expose.
- [Rig alerts](../alerts.md) deliver status changes with the console closed.
- [Attended opening](../roof.md) uses an explicit, short-lived decision
  from the rig console. The safety supervisor checks a closed shutter,
  current weather, other safety limits and confirmed park before motion.
  A lost reply never causes another Open.

#### Closing the roof as built

- **It is allowed for each roof**, and off to begin with. Opening is a separate permission.
  A roof cannot ask to be closed, since one that is not open has nothing left
  to close.
- **Park, confirm, close.** A roof that the telescope does not fit under is
  told only when every mount has said for a second, in answers read since,
  that it is parked, stands still and knows where it points, and no command
  is under way. Before that check the mounts' owners begin to refuse every
  move. If a mount moves all the same, it is halted and the roof is told to
  stop. A roof that clears the telescope closes at once, while the mount
  parks.
- **Closed means the shutter says so.** An accepted command proves nothing. A
  roof has 30 s to begin and 5 minutes to be closed.
- **What starts it:** a source with the response Close; a person, or an agent
  with the operate role; the end of a plan's night, if the plan parks; the
  watchdog. A source has it closed over a rig that rests too, if the roof is
  not known to be closed.
- **What fails is tried again** with growing waits, up to 30 s, for as long as
  the source asks. After five parks it only watches whether the mount is
  parked by now. The console says what does not work. It is not tried again
  if a person asked, since they see it.
- **A simulated mount does not count** for a real roof. The roof has to be
  marked as a simulator.
- **Stop** ends the routine, and stops a roof that is closing.
- **Shut down** ends the plan and the runs, parks, closes, and ends the
  cooling. For a gradual warm-up on a routine shutdown, use **End night**.
- **A drill** has one source count as unsafe until its response is done. All
  of it is real. It is refused while something is unsafe or under way, and
  the source's evidence begins anew afterwards. If the daemon is killed in
  the middle, the watchdog has to finish it, which drills that too.
- **Still to do:** a real roof; finding home first when the mount does not
  know where it points; a roof's own limit switches or a camera as a second
  opinion.

### Imaging pipeline

```text
driver frame ─► write file (temp, sync, rename) ─► journal capture + SHA-256
                                                     │
                         ┌───────────────────────────┼───────────────────┐
                         ▼                           ▼                   ▼
                analysis worker              preview and tiles      upload queue
                stars, HFR, background,      for the console        to PSF Guard
                optional solve
```

- **Formats.** **Local files** offers FITS by default or monolithic XISF.
  Seiza writes the same unsigned 16-bit samples and metadata through either
  writer. PSF Guard deliveries use FITS. Each writer streams into the
  same temporary file, hashing and publication path.
- **Headers.** The keywords N.I.N.A. writes, so PSF Guard's importer and
  other tools read the frames unchanged, plus Director's `PGCAPID`,
  `PGCALID`, `PGGRMS` and `PGHFR`. PSF Capture also writes `PGBAND` from
  the rig's filter settings; PSF Guard reads it and the plugin does not
  write it.
- **Built so far** includes FITS and XISF with headers. See
  [Frames on the disk](#frames-on-the-disk).
  [Star measurement](#measuring-stars) in
  [the analysis worker](#the-analysis-worker), and
  [solving](#solving-frames).
- **Analysis** never blocks the next exposure. Star count, HFR, background
  and noise arrive in rig state when ready and feed the autofocus and
  quality policies. Guiding RMS for the exposure comes from the guider's
  own events.
- **Solving** uses Seiza: a hinted solve first, then blind. Seiza's
  published timings are about 0.1 s for a hinted solve and under 0.2 s
  blind on 2 to 61 MP frames, so PSF Capture can afford to confirm
  pointing with pixels where the plugin compares mount coordinates.
- **Previews.** A stretched, debayered preview and a tile pyramid for
  zoom. The console can also ask for raw pixels of a region. Seiza has
  the stretch and debayer; the tiling is new.
- **Uploads** to PSF Guard run from a durable queue with retry and a
  rig-wide limit in KiB/s. **Plan → Upload limit** takes effect between
  chunks and persists across boots. The default is unlimited. Only FITS
  payloads are paced. Intentional delays extend the transfer timeout.
  Capture continues while transfers wait.
- **Disk.** Each exposure checks a free-space floor first. The rig keeps
  all local uploads by default. **Plan → Local copies** offers a review of
  older, confirmed Guard lights. Removal needs a separate confirmation.
  An interrupted removal stays in [restart checks](../recovery.md#local-copies)
  until a local operator checks the outcome.

### Guiding

Guiding is essential, and PSF Capture's guider is a Rust port of PHD2's
guiding core (decided). The port is a hard requirement of the product.
It is built and tested on synthetic data in parallel with the rest of
the work (decided), so it waits for no rig, no driver and no daemon.
Recorded data from rigs and nights on the sky then confirm it.

**What was read.** PHD2's source from `OpenPHDGuiding/phd2`: master at
commit 9174a18 of 2026-11-16, version 2.6.14dev1. Nothing was built or
run.

- **Licence.** BSD 3-Clause, in `LICENSE.txt` and in the header of each
  source file. The holders named are the Open PHD Guiding development
  team, Craig Stark, Bret McKee, Andy Galasso, Bruce Waddington, Ken
  Self, and the Max Planck Society for predictive PEC. The licence
  allows changed copies in source and binary form when its notices stay
  with them. GSServer's code may only be read; PHD2's may be ported.
- **Size.** 108,173 lines of C++ in `src/`. Camera drivers are 22,478
  of them and mount drivers 6,504, and windows and dialogs are most of
  the rest. The guiding core is 22,368 lines in 44 files. Predictive
  PEC is 4,047 more, with 1,666 lines of tests.
- **Shape.** The core is not a library. The guider class is a window,
  each algorithm's file holds its settings dialog, and the parts reach
  each other through global objects. About half of the core is
  algorithm, by the reader's estimate. A port is therefore a rewrite
  from a close reading and not a translation file by file, and calling
  PHD2's own code from Rust is not practical. Predictive PEC is the
  exception: its library has no window code and needs only Eigen.
- **Tests.** Only predictive PEC has automated tests: 44 cases with
  recorded data. Nothing tests star finding, calibration, the other
  algorithms, backlash compensation or dither.
- **Upstream.** PHD2's README asks for an issue before any pull request
  and says the maintainers are "no longer accepting PRs from all Github
  users".

**Three ways to guide.**

| Way | What it gives | What it costs |
|---|---|---|
| Drive PHD2 over its event server, as draft 2 planned | Proven guiding from the first night. | PHD2 is a desktop program with a window. It opens the guide camera and the mount with its own drivers, so it cannot use a device that regain owns without a bridge. Its state, its calibration and its failures sit outside the journal and the supervisor. |
| Change PHD2: a build with no window and a regain back-end | PHD2's code as it is. | A C++ and wxWidgets build on three operating systems, a fork to carry, and still a second program. The README's rule makes it unlikely that upstream would take the change. |
| Port the engine (decided) | One program. The guider uses regain's camera and mount drivers, follows the same supervisor, claims, safety and journal, needs no window, and runs on virtual time in tests. | The port, and the proof that it guides as well as PHD2. |

**What is ported.** Line counts are PHD2's and include the window code
in each file.

| Part | PHD2 source | Phase |
|---|---|---|
| Star finding and measurement, and the automatic choice of guide stars | `star.cpp` 1,154; `image_math.cpp` 1,397 | 0 |
| The simulator's model of a mount and a sky | `gear_simulator.cpp` 2,482 | 0 |
| Hysteresis, ResistSwitch, Lowpass, Lowpass2, Z-filter and Identity | seven files, 2,172 | 0 |
| The guide loop, the lock position, the lost-star and star-mass checks, and multi-star guiding | `guider.cpp` 1,957; `guider_multistar.cpp` 1,515 | 1 |
| The transform from camera to mount axes, calibration, and reuse of a calibration at another declination, pier side or rotator angle | `mount.cpp` 1,956; `scope.cpp` 2,412 | 1 |
| Declination backlash compensation | `backlash_comp.cpp` 1,293 | 1 |
| Dither and settle | `phdcontrol.cpp` 583; part of `myframe.cpp` | 1 |
| Guiding statistics and the guide log | `guiding_stats.cpp` 693; `guidinglog.cpp` 742 | 1 |
| Darks and the defect map | part of `image_math.cpp`; `Refine_DefMap.cpp` 532 | 2 |
| Predictive PEC, with its tests | 4,047, and 1,666 of tests | 3 |
| Guiding Assistant | `guiding_assistant.cpp` 2,068 | 3 |

With the smaller files around these, that is about 33,000 of PHD2's
108,000 lines to read. Not ported:

- the windows, dialogs and profile wizard, which the console replaces;
- camera and mount drivers, which regain, ASCOM and Alpaca replace;
- the event server and the log uploader;
- the drift, static and polar-drift alignment tools. PSF Capture's polar
  alignment works from plate solves;
- adaptive optics (deferred). [Comet tracking](../moving-targets.md#follow-target) uses Tomoshibi lock shifts in a local run.
- the few files under other licences, none of them on the guiding path:
  an INDI window under LGPL 2.1 or later, a JSON parser under MIT and a
  window control under the wxWidgets licence.

Some of PHD2's behaviour lives in its dialogs and must come across with
the engine. The profile wizard turns multi-star guiding on and sets the
minimum move from the image scale. Calibration step size comes from a
dialog's calculator.

**How it runs.**

- **tomoshibi is pure.** A guide frame, the time and the result of
  the last pulses go in; star measurements, a decision and the next
  pulses come out. It opens no device and reads no clock, as the
  Director core does not. That is what lets a recording replay through
  it.
- **The guide camera** is a second camera on the rig with the guiding
  role, on the same drivers and supervisor as the imaging camera.
- **Pulses** go to the mount's one owner task as commands with
  deadlines. **Start guiding** claims the guide camera and a guide claim
  on the mount, which allows pulses and nothing else. A slew takes the
  whole mount and stops guiding first. The owner refuses pulses while
  the mount slews, is parked or is suspect, and guiding stops with that
  reason.
- **The loop** keeps PHD2's order: expose, find the star, compute, pulse
  RA, pulse Dec, expose. A pulse whose result is uncertain is recorded;
  the next frame shows what the mount did.
- **Guide frames** are not science frames, so the save-first rule does
  not apply. The newest frames stay in memory, and they are written to
  disk when the star is lost, a calibration fails or the operator asks.
- **Records.** Each frame's offsets, pulses, star mass, SNR and HFD go
  to the console's guiding topic. Calibrations and their checks,
  dithers with settle times, and RMS per exposure go to the journal,
  and RMS goes into `PGGRMS`.
- **The guide log** is written in PHD2's format, so the log viewers
  people use for PHD2 open it unchanged.
- **Settings** keep PHD2's names, units and defaults, so the numbers
  from a rig's PHD2 profile carry over: RA on Hysteresis (minimum move
  0.2 px, hysteresis 0.1, aggression 0.7), Dec on ResistSwitch, pulses
  capped at 2,500 ms, a 15 px search region, and calibration in 750 ms
  steps over 25 px.
- **After a daemon restart** guiding starts fresh. It selects a star,
  reuses the stored calibration and settles before the session exposes.
- **A rig with no guide camera** can still dither, by a small mount
  offset. A 10Micron rig may run that way.

**Same first, then better.** The port reproduces PHD2 before it
improves on it, as autofocus matches Hocus Focus first. That includes
behaviour that looks odd: the algorithms run while output is off, and
they are never told that a pulse was capped. The port differs where
PSF Capture's rules require it, and the crate lists each difference:

- Time is an input. PHD2 reads the wall clock for the 45 s star-mass
  window, the settle timers, a 20 s stale-star rule and predictive PEC.
- Dither offsets come from a seeded generator, not C's `rand()`.
- A change of binning clears the calibration. PHD2 rescales it with an
  integer division that only sometimes has that effect.
- Calibration checks are recorded with the calibration: fewer than 4
  steps, axes more than 12.5° from square, a ratio of RA to Dec rate
  more than 0.20 from the cosine of the declination, and a Dec rate
  more than 20% from the last calibration's. PHD2 only warns. A rig
  setting decides whether a warning blocks an unattended start.
- A lost star raises an event and the policy decides. PHD2 reports the
  loss and keeps looping.

**Testing on synthetics, in parallel (decided).** tomoshibi takes
frames and time as inputs, so it runs with no camera, mount or daemon.
The port and its tests therefore start at once and run beside the rest
of the work. PHD2's own tests cover one algorithm, so the port brings
its own. Synthetic data comes first because its answer is known.

1. **Synthetic frames.** A renderer draws guide frames with stars at
   known sub-pixel positions, with read and shot noise, hot pixels,
   saturation, changing seeing, cloud and binning. Star finding is
   tested against the true positions, and each rejection rule against
   a star built to trip it.
2. **A synthetic mount.** PHD2's simulator models periodic error,
   drift, Dec backlash and stiction, seeing and cloud, but it runs in
   real time and is not repeatable. Its model is rewritten with a seed,
   on virtual time, in tomoshibi's synthetic crate. Calibration must recover
   the camera angle and the rates the model was given. Closed-loop
   guiding must hold a stated RMS against a stated disturbance, and
   dither must settle within a stated time.
3. **PHD2 on the same synthetics.** PHD2's simulator camera can take a
   folder of FITS files as its image stream, by a profile setting. PHD2
   on a desk, with no telescope, then measures the same synthetic
   frames, and its `GuideStep` events are the reference for star
   finding. PHD2 guiding its own simulated mount gives a reference RMS
   for the closed loop, though not a repeatable one. This record read
   the code for both and ran neither.
4. **Predictive PEC's tests** come across with their recorded data.

Synthetics show that the port is correct and stable. They do not show
that it behaves as PHD2 does on real stars and a real mount. Recorded
data and the sky show that:

5. **Control replay from guide logs.** Each row of a PHD2 guide log has
   the star's offset on the camera, the RA and Dec distances given to
   the algorithms, what the algorithms returned and the pulses sent. The
   header has the calibration and every setting of the six plain
   algorithms. The port must return the same pulses from the same rows,
   within the log's rounding. Rigs that run PHD2 already have these
   logs, so this needs no new hardware either. The log lacks the
   backlash limits and some predictive PEC settings, and it cannot test
   star finding.
6. **Star replay from frames.** [Record guide stars](../guide-replay.md#record-guide-stars)
   from a local PHD2 event server. Match each `GuideStep` to the numbered
   crop returned by `get_star_image`. For full fields, verify that the
   crop occurs once in the FITS from `save_image`. Seiza handles FITS.
   Tomoshibi measures the same star offline and reports centroid, mass,
   SNR and HFD differences. The recorder moves nothing.
7. **On the sky.** The same rig and target, with PHD2 and the port in
   alternating blocks. The comparison is RMS in arcseconds from each
   log and star shape in the science frames, which PSF Guard measures.

**Order of work.** The guider is a track of its own beside the phases.
Tomoshibi provides the star measurements, algorithms, log reader and
control replay. [Guide replay](../guide-replay.md) checks recorded PHD2
and Capture sessions. [Compare blocks](../guide-replay.md#compare-blocks)
pairs alternating sessions, checks times, scale and exposure, and tests
the measured difference against the rig's preselected RMS margin.
An on-sky comparison and science-frame inspection are still needed.

- With Phase 0: the crate, the synthetic frames and mount, star finding
  and star choice, the six plain algorithms, and the guide-log reader.
- With Phase 1: the transform, calibration and its reuse, the guide
  loop with multi-star guiding, backlash compensation, dither and
  settle, and the guide log, all in CI on the synthetic mount.
- With Phase 2: the guider meets real equipment, and the sky comparison
  runs.
- With Phase 3: predictive PEC and the Guiding Assistant. Predictive
  PEC depends on nothing else and has its own tests, so it can start
  earlier if a rig needs it.

**Licence and name.** tomoshibi carries PHD2's licence text and
copyright notices, and each ported module names the PHD2 file it came
from and the upstream commit. The licence's third clause forbids using
the holders' or contributors' names to promote a derived product
without written permission. The guider is therefore not named after
PHD2, and the documentation states its origin plainly: ported from PHD2.
The repository is under the BSD 3-Clause licence, as PHD2 is.

#### Guiding as built

`capture-guide` runs tomoshibi's session on the rig. Its thread asks for a
frame, looks at it and sends the pulses, all through the devices' owners.

- **Two kinds of claim.** Guiding has the guide camera to itself. Of the
  mount it has the guide pulses only: nobody else may send any, and every
  other command goes ahead. One that may move the mount ends the guiding,
  and so does an operation that claims the mount, such as centring. So a
  person or a run never has to stop the guiding first.
- **What the owner refuses.** A pulse of more than 3,000 ms, and any pulse
  while the mount slews, is parked, does not track, does not know where it
  is, or has not answered since something went wrong.
- **The journal** has when guiding started, each new calibration, each
  dither with the time it took to settle, and how it ended, with its RMS.
  Pulses and guide frames are left out. They are the only commands that
  are: at one or two a second they would bury the rest. The guide log in
  PHD2's format has them. A manual pulse has a journal entry with the
  operator, direction, duration and result.
- **Settings** are PHD2's for a new rig, from the image scale and the
  mount's guide rate, as its wizard makes them. The console asks for the
  camera, the exposure, the scale and how to settle, and nothing else yet.
- **The calibration** is kept for each guide camera and side of the pier,
  and tomoshibi adjusts it for the declination. tomoshibi could also turn
  one for the other side, as PHD2 does, but only if someone has set whether
  the mount's declination reverses there. A second calibration costs two
  minutes once, and cannot be set wrong. It is made anew when the mount, the
  size of the frames or the guide rate is another, or when the scale is off
  by more than 5%. A camera that was turned cannot be noticed.
- **The star is lost:** it goes on looking for it. No star at the start, a
  calibration that fails, five pulses in a row that fail, or a camera that
  fails ends the guiding, with the reason.
- **Not settled in time** is a warning, and guiding goes on. The next light
  is taken: a night of slightly trailed frames shows more than none.
- **East and north are positive** in the API, for errors and pulses alike,
  so a correction has the other sign than its error.
- **The simulated mount wanders** in both axes, for both cameras. Without
  that a guider that does nothing would look perfect.
- **Tried on the simulated rig only.**
- **[Inspect the star](https://github.com/theatrus/psf-capture/issues/44).**
  Loop shows an automatic candidate without guide corrections. The
  calibration view measures near the moving star. Each guide step names
  its exposure in a short ring of frames. The overview, marker, cutout
  and raw cross-section come from that frame. A lost lock clears the
  measurement. `GET /api/v1/guiding/star/{camera}` and the read-only tool
  `inspect_guide_star` return the same view. Rendering uses Seiza stretch
  on the preview workers. The guide thread never waits for the browser.
- **Pulse test.** A manual pulse reserves the guide output across the
  command. A running plan, active run, guide claim or busy science
  camera blocks it. A paused run can resume once the pulse and any
  borrowed preview have ended.
- **During a light.** The header records `PGGRMS` when the scale and
  settled samples are available. Loss evidence includes frames from
  before and after the event. Off-axis guiding holds through an autofocus
  sweep and settles again before the next light.
- **[Darks and defects](https://github.com/theatrus/psf-capture/issues/45).**
  A stack of covered, unsaved darks produces a Seiza FITS master.
  The operator chooses Off, Dark or Defects. A guide session checks
  the camera, exposure, settings, temperature and file before use.
  Tomoshibi corrects a private copy of each matching guide frame. The
  guide report says which master it used or why it kept the raw frame.
  See the [bench procedure](../guide-darks.md).
- **[Calibration checks](https://github.com/theatrus/psf-capture/issues/46).**
  Warn, retry once or hold for operator review. The checks apply before
  restoring a calibration and before settling with a new one. Run shows
  guide status, RMS and problems. Guiding shows the age, side of pier,
  rates, pulse counts and axis error. The simulation can calibrate on
  a synthetic guide field without a downloaded star catalog.
- **[Guiding Assistant](../guide-assistant.md).** A commissioning run
  measures one star without corrections and can test Dec travel after
  sampling. Tomoshibi recommends settings after at least two minutes.
  The report stays in the journal. Applying settings is manual.
- **[Predictive PEC](https://github.com/theatrus/psf-capture/issues/48).**
  Omit `predictive_pec` for Hysteresis. An empty object selects automatic
  learning. Supply `worm_seconds` for a fixed period. The [local runtime
  adapter](../../integrations/tomoshibi-runtime/) passes this to Tomoshibi
  before starting the runner. Every new session and calibration retry
  builds a fresh model. The guide steps report `pec_period_seconds` once
  known. No learned model is saved with the calibration. Manual guiding
  with a different RA strategy holds the next light for operator review.
  The synthetic six-cycle check in `capture-guide` learned 240.11 s for
  a 240 s period, with 0.079 px RA RMS over its last two cycles compared
  with 0.223 px for Hysteresis. Field results remain open.
- **[Mount dither](https://github.com/theatrus/psf-capture/issues/50).**
  Without guiding, use a pulse radius of 1–1500 ms per axis. Tomoshibi
  draws offsets around the starting point and Capture sends the difference,
  up to 3000 ms per pulse. A new pointing starts a new pattern. The request
  bounds commanded time. Actual sky motion depends on guide rate and backlash.
  The operation reserves every camera on that mount through the timed
  settle (0.1–60 s). No guiding or concurrent exposure can take the same
  path. A pulse error or lost tracking pauses the run for inspection.
  Local sequences count saved lights and accept a one-shot dither.
  Guard uses the Director's filter cadence. Both use the same move and
  record the actual pulse times and settle duration.

**PHD2 beside the port (Proposed).** `capture-guider-phd2`, a small
client of PHD2's event server, stays in the plan as a comparison tool.
It serves the sky comparison in step 7. With the port a hard
requirement, the plan no longer leans on PHD2 as a fallback guider. The
client works where PHD2 can open the devices itself, such as a Windows
rig with an ASCOM mount. PHD2's master has an Alpaca client
for mounts and cameras on every platform, labelled experimental. With
the Telescope type that
[Mount drivers in regain](#mount-drivers-in-regain) proposes for
regain's Alpaca server, PHD2 could reach a regain mount the same way.

**Guide output.** Capture sends pulses through the mount driver. Camera
ST4 relays are out of scope. A mount without pulse support can still
track unguided.

### Managed acquisition

PSF Capture runs a Director program with the crates PSF Guard already has.

| Piece | Today | In PSF Capture |
|---|---|---|
| `psf-guard-director-core` | Decides Acquire, Continue, Wait, Check in, Stop or Complete, each with a reason. Issues preparation as data: Unpark, Center (with rotation), Before target, Dither, Switch filter, Set readout mode. Holds the night's recovery state machine, dispatch checks, visibility and Moon rules. | Linked directly. Each issued preparation maps to one PSF Capture operation, and the operation's outcome maps to the core's Succeeded, Failed or Uncertain. |
| `psf-guard-director-ledger` | The durable execution store: reservations, capture receipts, preparation records, the per-rig night store. | Linked directly. It is the record of what the program has spent. |
| `psf-guard-director-runtime`, `director-ffi` | The sidecar and its named-pipe protocol for the C# plugin; a test fixture. | Not used. There is no process boundary to cross. |
| HTTP wire types | Private structs inside the PSF Guard server. | **PSF Guard work:** move them to a crate both programs build. |
| Status report | Opaque JSON whose fields the C# reporter defines. | **PSF Guard work:** a typed report, carrying what the Sync plugin adds today (activity, filter, exposure, counts, last frame, dither, autofocus and flip times). |
| Execution mode | `native_imaging_v1`, `native_single_target_v1`. | **PSF Guard work:** a new mode for PSF Capture, so the server can tell the backends apart. |

The loop:

```text
pair ─► report equipment ─► request workload ─► open the ledger
at each boundary:
  read rig state ─► ask the core
    Acquire:   run the preparation the core issues, report each completion
               ─► dispatch check ─► reserve the capture ─► Expose ─► save
               ─► record the receipt
    Wait:      show the reason; park if the policy says so
    Check in:  deliver receipts; take a program revision at this boundary
    Stop, Complete: release the workload, quiescent and parked
after an interruption: verify camera idle, mount stopped, guider stopped,
  then reconcile
```

What the plugin leaves to N.I.N.A., and PSF Capture must therefore own:

- connecting, cooling, warming and disconnecting (in N.I.N.A.'s outer
  sequence today; **Start up** and **Shut down** here);
- centering and rotation, with a pixel solve to confirm;
- autofocus and its triggers (the plugin uses target start, filter change,
  30 minutes and 5 °C);
- guiding, dither and settle;
- the meridian flip;
- park, unpark, park during waits and the abort policy;
- the safety watchdog and enclosure clearance;
- panel flats and darks;
- the site, horizon and Earth-orientation data.

Rules carried over unchanged: after slow preparation, re-read the rig and
ask the core again before exposing; a hook or routine that takes time
reports its duration; no failure turns into permission to acquire; with
PSF Guard unreachable, work continues only inside the cached program's
limits.

An **ad hoc run** ("20 × 300 s of H-alpha here, now") is a small local
program given to the same executor with a local ledger. It needs no PSF
Guard. **Decided:** that is the whole of standalone use; planning stays
in PSF Guard, whose Director plans PSF Capture runs. A simple form of it exists: see
[Exposure runs as built](#exposure-runs-as-built).

What PSF Guard's server takes from a Director client today is enough to
start with. This was read from its code and documents on 2026-12-23, and
tried against a real server since:

- **Without changing PSF Guard:** pairing with a code, the equipment report,
  the program, the status that **Rigs › Live** shows, workloads in the mode
  `native_imaging_v1`, check-in and frame uploads. The pairing wants a
  N.I.N.A. profile's UUID, for which a rig can make one of its own.
- **Better with a change:** the crate of wire types, a typed status, and a
  mode of PSF Capture's own, as in the table above.

PSF Guard sends a rig no hardware commands today, by design. That stays.
The console is the control surface, and PSF Guard links to it.

#### The tie to PSF Guard as built

`capture-director` is a Director client. It uses PSF Guard's own
`psf-guard-director-core` and `psf-guard-director-ledger`, pinned to a
revision, and changes nothing there.

- **Pairing.** A code from PSF Guard is exchanged for a token. The rig makes
  up the N.I.N.A. profile's UUID that the pairing asks for, and keeps it when
  it is paired anew. All of it is in `director.json` in the data folder. That
  is not the operating system's credential store: a daemon that starts with
  the computer, with nobody signed in, cannot count on having one. The token is in no log, journal
  record or answer of the API.
- **Equipment report.** One camera's: its filters by slot, its limits, and
  the gain and offset for templates that leave them to the camera. The
  configuration's identifier is made from what is in it, so the same
  equipment is the same configuration after a restart. PSF Guard takes the
  first report by itself. If another client owns the rig's policy, the report
  waits there to be accepted, and the console says so.
- **Plan.** Asked for every minute, with its ETag. While PSF Guard
  cannot be reached the last plan stays in sight, with the reason.
- **Status.** Sent every minute, and every 15 s while a plan is carried
  out: what the rig does, for which target, and where the mount points.
- **Who may.** Pairing and settings need the configure role. Asking for the
  plan, starting it and stopping it need the operate role.

#### Carrying out a plan as built

A person starts a single night or enables a recurring start at dusk.
Every run follows the loop above until dawn.

- **Nightly starts are off by default.** A configurator can enable or
  resume them with `POST /api/v1/director/nightly` or `schedule_nights`.
  Operators can suspend or cancel future starts. Changes use the current
  schedule id. The global Stop and shutdown suspend future starts. Plan
  pause and Stop plan still control just one run.
- **Dusk uses the observing site and the plan's solar threshold.** Arming
  after dusk selects the following night. Both automatic and manual starts
  record the claimed dawn together with the running plan in `director.json`.
  A restart can resume that run. A backwards clock step, cancellation or
  early stop cannot trigger the same scheduled night again.
- **Automatic admission requires fresh evidence.** The scheduler refreshes
  Guard, checks its clock, validity window, equipment report and recipe,
  and requires a safe monitor with no overrides or drills. Roof readings
  must be open. Check mount position and parking support. Reservations and
  active local work take priority. A blocked start retries until dawn.
  Equipment, monitoring and plan settings bind the schedule to its rig.
  Pairing changes clear it. A changed target list still uses the latest plan.

- **The same operations as an exposure run.** `capture-session` lends them:
  centring, guiding, dithering, the flip, autofocus and the light. While they
  are lent, that camera takes no other run. The planner says which one is
  next, except that the flip, autofocus and a guiding that ended are seen to
  before each frame whatever it says.
- **[Manual control](https://github.com/theatrus/psf-capture/issues/5).**
  Pause finishes a light already under way and releases the guider. The
  plan keeps its camera reservation, safety monitoring, tracking limits
  and dawn deadline. A manual frame has its own command receipt. A queued
  focus sweep waits for the next managed light's filter and pauses the
  plan on failure. The pause and pending sweep survive a restart with
  recovery enabled. Resume checks equipment, safety, work and available
  time before selecting a target again.
- **[Next light](https://github.com/theatrus/psf-capture/issues/52).**
  Recenter and Dither share an automatic move when one is due. A requested
  flip waits for the crossing and keeps tracking limits in force. A target
  change cancels that request. Skip target asks the
  [Director ledger](../../integrations/director-ledger/README.md)
  to withhold all goals for the displayed target for one decision.
  A night with no other option waits once. Both planning and reservation
  use the reduced selection. The grant and its stored counts stay intact.
  Pause and restart preserve pending actions. Each request and withdrawal
  appears in the journal.
- **The work.** PSF Guard gives a rig one workload at a time. Its program and
  its ledger are in `plans` in the data folder, and `director.json` says how
  far PSF Guard has come with it. The request's identifier is on the disk
  before it is sent, so an answer that was lost is asked for again. A start
  whose answer was lost is never repeated. That workload is reconciled, and
  another one requested.
- **Another plan** takes the place of the work between two frames. That the
  frames just taken now count is no change. That it wants more of what was
  taken is one, but it waits until nothing else is left to take.
- **Without PSF Guard** the rig can use the work it still owns until its
  expiry. Frames and events wait on disk. A temporary check-in failure keeps
  the original receipts for retry. Before handing work back the rig records
  that intent. A lost reply leaves the handoff pending across a restart.
  Capture requires a fresh grant to expose again. Once Guard acknowledges
  the work, the last reader closes the ledger before removing both files.
- **The night** is from dusk to dawn at the rig's own site, or at the one
  PSF Guard has. Dusk is where the Sun is 12° down, unless set otherwise. The
  planner begins no frame that would end after dawn.
- **Failures** are tried again after 10 s, 30 s, 1, 2 and 5 minutes, and then
  every 5 minutes until dawn. An exposure run pauses after six, but here
  nobody may be there to resume it. The mount does not track through the
  longer waits.
- **An unknown outcome.** A command that may or may not have run is recorded
  as uncertain. The ledger then takes no more frames, so the work is given
  back and new work requested.
- **Stop** ends the plan, as does an abort of the camera. It is looked for
  before each operation, since it may have come while PSF Guard was asked.
- **The end.** At dawn the rig parks, and releases the work. A plan that is
  stopped keeps it for the next start. If a flip is set, the mount is still
  stopped at its limit.
- **A restart.** The plan in `director.json` keeps its start, night and
  site. An active plan can continue after a minute if the
  [restart checks](../recovery.md) and the usual start checks pass.
  An interrupted focus sweep, centering, alignment, survey or flip rehearsal
  requires review, including the interval between commands. The journal
  retains the interrupted task and its time through repeated restarts.
  A restart that needs review pauses the plan. Accepting current readings
  leaves that pause in place. Frames saved before the crash count once.
  Review shows the recovered count, target and queued actions. For a local
  run it also shows the next frame, including the step within repeated
  rounds. An earlier plan frame belongs to the sample at its recorded
  time. Guard chooses again when work continues.
  - Up to an hour after dawn it sees the plan to its end, which parks the
    mount. Later than that nothing moves, as someone may be at the rig.
  - After five restarts without a frame in between it stops, since the plan
    may be what ends the daemon.
  - A clock that is behind the plan's start is waited out.
  - A mount that lost its position is not homed by itself. The plan waits
    until it is found.
  - A setting turns all of this off. Exposure runs still stay paused.
- **Uploads.** One at a time, the oldest first, with the file's SHA-256. A
  frame that PSF Guard refuses for good stays on the rig, and the journal has
  the reason.
- **Tried** on the simulated rig with a real PSF Guard, and in tests with a
  stand-in for it. No plan has run on real equipment or for a whole night.
- **Safety.** The plan waits while [the supervisor](#safety-as-built) says
  that it is not safe. If nothing watches the rig, the person who starts the
  plan says that someone stays with it.
- **PSF Guard's limits.** Its program has no altitude floor for a project of
  its own. The rig's holds for all of them. The pinned Guard planner treats
  a rejected light as pending. The [grading patch](../director-matrix.md#test-a-guard-server)
  joins the imported FITS capture ID with the same rig and goal's saved
  receipt. Only Guard can issue the replacement.
- **Framing and camera settings.** Capture reports supported square bins,
  readout modes and control ranges. The plan shows gain, offset, binning,
  readout mode and sky angle. Capture validates every goal before starting
  and checks the active assignment against the live camera before a light.
  Any changed request during preparation gets a fresh decision. A light
  carries its own camera settings through retries and focus frames. A
  requested sky angle needs a connected rotator and a confirming solve
  within 0.5°. A later motor shift beyond tolerance triggers a fresh solve.
  `PSFREQPA` and `PSFSOLPA` distinguish requested and last solved sky
  angles. `ROTMECH` records a stationary motor reading.
- **Flip clearance** applies the site horizon and pier limits before a wait or side change.

#### Exposure runs as built

`capture-session` begins with runs of exposures: steps of a filter, an
exposure, a type and a count, gone through round by round. It uses neither
the Director core nor its ledger. Those are for
[PSF Guard's plans](#carrying-out-a-plan-as-built), which borrow its
operations.

- **It runs in the daemon.** The console starts it and shows it; closing
  the console changes nothing. Each camera can have one run at a time.
- **Saved sequences** live in the rig journal. **Load** copies the camera's
  steps, rounds, target, guiding and flip settings into a draft. Check the
  equipment, then choose **Start run**. **Update** changes the named draft
  for all consoles. Counts and pending actions stay with the current run.
- **Stop when** sets a local date and time, a minimum target altitude,
  or nautical dawn (Sun at −12°). The site comes from the configured
  mount. The daemon records the earliest cutoff in UTC when the run starts
  and keeps it through a restart. It checks that each frame still fits
  after preparation. Run and Journal show which limit ended the run.
- **Each frame is an ordinary command,** so all that holds for a single
  light holds here: autofocus runs first when it is due, a full disk
  refuses the exposure, and the frame is measured and solved.
- **It claims no device.** Between two frames anyone may use the
  equipment, and the run waits until they are done. It then selects its
  filter again, and centres its target again if the mount was moved.
- **History** opens a saved capture without stopping the run. Journal
  file links open the same view. **Live** returns to the latest frame.
  Each capture uses the journal ID of its exposure command. The image
  folder checks the file and its digest before decoding. Measurements
  and solutions are stored by that ID when available.
- **Pointing drift** compares the solved centre of each available saved
  light with the run target. Outside the target tolerance, it centres again
  before the next eligible light. Solutions from before a correction,
  another run or a moving mount cannot trigger a correction. The console,
  journal and FITS header flag frames taken during mount motion.
- **A frame counts after a verified save.** A restart reads the latest
  run per camera, even if another camera filled the recent history. It
  advances over contiguous saved receipts for the same run. An interrupted
  write without a complete receipt leaves that frame next.
- **Failures.** A frame that fails is tried again after 10 s, 30 s, 1, 2
  and 5 minutes. That is long enough for a device to reconnect. After the
  sixth failure in a row the run pauses and says why. Any frame that works
  starts the count anew.
- **Pause and End** wait for the frame under way, and can be taken back
  until it is done. They end a wait at once. **Stop**, or an abort of any
  device the run is using, loses the frame and pauses the run, since
  whoever sent it wants the equipment still.
- **[Check](https://github.com/theatrus/psf-capture/issues/41).**
  `POST /api/v1/exposures/check` takes the same request as Start. It
  returns frame order, exposure bounds, equipment use, safety, limits,
  warnings and blockers. A View account can check a draft without taking
  a turn, recording an action or issuing a device command. Start checks
  again under the run lock.
- **[Loop](https://github.com/theatrus/psf-capture/issues/43).** During
  manual work or pause, `POST /api/v1/loops` takes unsaved previews on
  one available camera. The loop keeps its camera while the focuser can
  move. `GET /api/v1/loops` lists progress. `DELETE /api/v1/loops/{camera}`
  finishes the current frame. The daemon keeps looping across browser
  reconnects. Restarting the daemon clears all loops. Preview frames do
  not use the plan grant or advance the sequence, AF queue or dither.
- **[Step](https://github.com/theatrus/psf-capture/issues/41).** From pause,
  `POST /api/v1/exposures/{camera}/step` applies the Resume checks and
  takes one scheduled frame. It handles cooling, focus, centring, guiding,
  flat trials, retries and run limits as usual. A successful save returns
  control or ends the run on the final frame. Only saved lights advance
  the dither count, which survives pause and restart.
- **[Manual control and focus](https://github.com/theatrus/psf-capture/issues/3).** Pause opens the
  equipment controls. A test frame or **Focus now** leaves the counts
  unchanged. **Focus next** queues one sweep on the next light's filter.
  Darks, flats and manual frames skip the queue. A pending request survives
  a restart. Removing it leaves the run alone. Cancelling a sweep in
  progress or failing to focus pauses the run before the light.
- **Next light** accepts one **Recenter**, **Dither** or **Flip** alongside
  autofocus. Remove the request before it starts to cancel. A requested
  dither shares a scheduled dither, using the configured radius or five
  guide pixels. A requested flip waits for the configured crossing and
  stops tracking at the same limit as an automatic flip. The mount must
  report its pier side near the target, within two hours of the flip.
- **Guiding.** A run may guide, from before its first light until it pauses
  or ends, and dither after every so many lights. It stops the guiding to
  centre and starts it again afterwards. Each light waits until the guiding
  has settled. A star that stays lost for a minute, or guiding that failed,
  counts as a failed frame, and the next try starts the guiding anew. If a
  person stops the guiding the run pauses. Guiding that someone else started
  on the same camera is used, and left on.
- **Tracking.** If the mount tracked when the run was started or resumed
  and no longer does, the run pauses before the next light. A mount that
  did not track from the start is left to the person: a bench has none.
- **A target.** A run may have one. It is centred before the first light,
  after every resume, and when the mount says it is more than 5′ from
  where it was centred, or is slewing. Darks and flats do not wait for it.
  A centring that fails is tried again like a frame. One that someone
  cancels pauses the run. Autofocus comes after it, on the target's own
  stars, so a rig far out of focus has to be focused by hand first.
- **A restart leaves a local run paused.** The run keeps its tracking
  requirement. [Restart checks](../recovery.md) compare the last rig
  checkpoint with two fresh equipment polls. Run shows the gap, last frame,
  interrupted commands and next step. A second crash retains the original
  evidence until a decision commits. Plans have a separate restart policy.
- **Tried on the simulated rig only.** A run of 12 frames was interrupted
  by a killed daemon and by Stop, resumed after each, and left 12 files.
- **Run controls.** Named sequences support time, altitude and dawn limits.
  Captures mark mount motion and guide loss. Solved lights can trigger
  recentering. The guide policy can interrupt the exposure and retry.
- **Automatic flats.** Each panel or twilight step probes its own filter
  and optional mechanical rotation. Raw signal and clipping decide whether
  a frame is saved. Trials are journaled separately. The operator positions
  the telescope or cover. Each panel step can set and verify a lamp level,
  then turn it off on exit. History retains the readback, signal and matched
  dark settings. Seiza writes the level as `FLATLVL` in FITS and XISF.
- **[Cover and lamp](../flat-panel.md).** The main camera can use a
  Regain OFP2, an ASCOM or Alpaca CoverCalibrator or a simulated panel.
  Pause to move the cover or set brightness. Park before cover motion.
  Run checks the path at the shutter. Stop interrupts panel and rotator
  work alongside exposures and mount motion.

#### The meridian flip as built

`capture-session` handles scheduled flips, **Flip next** and an attended
**Flip check**. A rehearsal leaves the current sequence paused.

- **Two numbers**, in minutes by which the target is past the meridian: when
  to flip (5), and how far the mount may track before that (up to the flip,
  unless told less). A mount or pier that needs room has the second one
  before the meridian, and the mount stands still in between.
- **Before each light** the run asks whether the light would end in time. If
  not, it stops its guiding, waits, and sends the mount to the target anew.
  That is the flip: a mount chooses its side when it is sent somewhere. The
  same check comes again after centring, guiding and autofocus, which take
  their time.
- **Flip clearance** checks both endpoints and one-second samples of the
  target path against the site horizon, altitude and declination limits.
  Pier limits apply to the tracking side up to the stop, and the expected
  destination through reacquisition and the first light. Centre and optional
  AF use at least their requested exposure times. Five timed samples on
  this camera add a measured P90 minimum for each. Local runs, Guard,
  queued flips and rehearsal repeat the check at the equipment boundary.
  A blocked interval pauses the run before motion. A preview or queue
  request can be refused sooner. Dispatch still checks current telemetry.
  The controller owns the mechanical path and its interlocks.
- **Where the target stands** comes from its planned coordinates, never from
  the mount's. The side comes from the mount. A mount on the east side is
  due half a day later, below the pole.
- **Sidereal time** is in the mount's state as one number, a moment at which
  it was 0 h. It does not change, so it costs no events, and the console
  can say when a target crosses. A rig that does not know it refuses the
  flip. For a real mount it comes from its site and the computer's clock.
- **After it**, the target is centred as always, and the mount has to say
  that it is on the other side. One that is not is stopped at once, since
  nobody knows how much further it can go. That is a failed try, with the
  waits of a failed frame, and after the sixth the run pauses. With
  **Park on failure** enabled, a failed side check parks the mount and
  pauses the run if the position is still known.
- **A mount that stopped at its own limit** past the meridian is flipped, not
  taken for one that broke.
- **A run that rests**, paused or over, does not flip. It still watches the
  mount, and stops it where the last light would have had to end, unless
  the mount was sent elsewhere. A daemon that is not running cannot, so the
  mount's own limits have to be right.
- **The simulated cameras** see the sky upside down on the east side, so a
  flip there is a real test of centring and guiding.
- **Tried on the simulated rig only.** A guided run of 20 s lights waited 13
  s, flipped, was centred to 0.1″ nine seconds later, calibrated on the new
  side and went on. The solved lights had turned by 180.0°.
- **Mount limits** in Setup check the local horizon, altitude, declination
  and hour angle on each side. A separate tracking monitor stays active
  during a pause. The mount controller determines the physical slew path.
- **Flip check** previews a move that is due, borrows the camera and uses
  the same centring and verification as a run. It restores active guiding
  and waits for settling. **Refocus** repeats the saved sweep. A stop,
  failure or interrupted daemon holds further lights until review. The
  journal keeps the outcome, side, offset and stage times.

#### Centring as built

`capture-pointing` centres a target in a camera's frames. The console's
Mount page and an exposure run use the same routine.

- **The loop.** Slew, wait until the mount has stood still for 2 s, take a
  frame, solve it, and stop if the target is within the tolerance.
  Otherwise slew again, aiming off by what was measured. It ends after
  five frames.
- **It corrects by aiming off, not by syncing.** A sync changes a mount's
  pointing model, or on some mounts its idea of where home is, and a wrong
  solution would do so for the whole night. The correction is a turn of
  the sphere from the place that was solved to the target, applied to the
  last aim. That holds near the pole, where differences in right ascension
  do not.
- **Coordinates.** Targets are J2000. The mount is sent J-now, through SOFA
  in `capture-astro`. The loop removes residual pointing offsets. The
  [refraction estimate](../mount-drivers.md#refraction) stays separate
  because a controller can apply its own correction.
- **It claims the mount, the camera and the filter wheel,** so there is one
  centring at a time and nobody can slew in the middle of it.
- **Its frames are lights that are not saved.** One that does not solve is
  taken once more for twice as long. If that does not solve either, it
  fails.
- **It distrusts what it sees.** It does not correct if the camera points
  more than 10° from where the mount was sent, or if a correction made
  things three times worse. It fails if the mount stops more than 30′
  short, does not start within 10 s, or slews for 10 minutes.
- **Refused before anything moves:** a camera without a mount, a parked
  mount, a mount that does not know its position, one that is slewing,
  and a filter the wheel does not have.
- **Cancel, Stop, or an abort of any of its devices** ends it, and stops
  the mount if it was slewing. The mount is not sent back.
- **Tried on the simulated rig only.** Its camera sees the sky 3′ from
  where its mount says, and the second frame was within 1″.
- **Targets by name.** `Names` in `capture-astro` searches Seiza's
  `objects.bin`, for `GET /targets?name=` and the console's name field. An
  exact designation comes first, then popular names that have every word
  that was typed, the widest object first, then longer designations. The
  catalog lacks many popular names (Heart, Jellyfish, Tarantula), so 43 are
  listed in the code, each beside a designation the catalog has.
- **A name never keeps another target's coordinates.** Changing the name
  clears coordinates that came with the old one, so the mount is not sent
  to the last target under a new name. Enter in the name field picks the
  first match and does not start a slew.
- **Moving targets.** The local [Horizons cache](../moving-targets.md)
  adds planets, comets and minor planets to name search. A saved sequence
  keeps the source table and site. Centering refreshes at each slew and
  solve. A light must fit within the table and clear the local horizon and
  pier limits. The FITS position uses the shutter midpoint. Optional
  **Follow target** shifts the guide lock, leaving the controller sidereal.
- **Still to do** is a sync where a mount needs one.

#### Connecting a mount as built

`--regain-mount MAKE` with a port or an address, and `--site`, connects a
mount of any of the four makes. None has been tried on a real mount.

- **A worker for each mount**, `regain-device MAKE mount serve`, holds the
  link and regain's position guard. The daemon ends one that hangs. The
  position state is a file for each make in the data folder.
- **regain gives up a link after one failed exchange**, so that nothing is
  sent into an unknown state. The daemon then ends the worker and starts
  another, at first after a second and later every 30 s. Opening a link only
  reads. No command is repeated.
- **The mount need not be there** when the daemon starts. A rig's computer
  often starts before its mount has power. A wrong port or address looks the
  same, and the mount's card gives the reason.
- **What a reconnect proves** is left to the guard. A mount that says it is
  at home, and was last seen elsewhere, has lost power, and its position is
  unknown. One that went on tracking is trusted as before.
- **Stop is the exception.** Mounts do not answer a stop, so one written to
  a dead link looks sent. A stop therefore counts only once the mount has
  answered a status read after it. If it does not, the daemon connects again
  and sends the stop once more.
- **Site and time** go to the mounts that need both, iOptron and ZWO, and
  only while they stand still: a new time shifts the right ascension they
  report. The time goes out on the whole second, since half of one is 7.5″.
  A mount that refuses them twice is used without. 10Micron keeps its own,
  which its pointing model was made with. Sky-Watcher's driver computes with
  the site itself.
- **Sidereal time** comes from the site and the computer's clock. A clock
  that is a minute off flips a minute off.
- **The name** is the make's, since the model is known only once the mount
  answers. The model and firmware are in its state.
- **Tried** with regain's simulators of all four makes through their
  workers, and with a simulated CEM120-EC2 on a TCP port. On that one, the
  mount was switched on after the daemon, centred, guided and taken away in
  the middle of a run. Guiding failed after five pulses. The mount came back
  tracking, and the run started guiding again by itself. After a power cut
  the mount said it was at home. It was refused every move until it had
  searched for it. `cargo run -p capture-driver-regain --example fake-mount`
  is that mount.
- **Still to do:** a real mount of each make, over its real port; the
  mount's own meridian setting, which has to be set at the mount for now.

#### The mount's watchdog as built

The first part of the [watchdog](#safety): it stops the mount when the
daemon is gone. Before this, a slew went on to its end and the mount tracked
on towards its pier.

- **A process of its own**, `psf-capture watchdog`, which the daemon starts
  once its rig has a real mount. It has its own process group and no window,
  so Ctrl+C and a closed terminal do not reach it. The daemon starts another
  if it ends.
- **The lease is a pipe.** Every 2 s a task of the daemon writes which mount
  it has. A dead daemon ends the pipe, so the watchdog knows at once. A last
  word says that the daemon stops in good order, and then nothing is done.
- **A daemon that hangs** says nothing for 30 s. It is ended, since it holds
  the mount's port and nobody can reach it anyway. The silence is counted in
  steps of a second, so a computer that wakes from sleep is not a hung daemon.
- **A slew is stopped at once**, and has to be seen to stop. A mount that does
  not answer is tried again and again, up to an hour past its time.
  Except on Windows, regain's own worker outlives the daemon for a moment and
  may stop the slew first. Then the journal has nothing of it.
- **The tracking is stopped later**, after 5 minutes unless set otherwise,
  if no daemon is back. A daemon that starts again within that time finds the
  mount still tracking and can go on with the night.
- **Restart handoff** keeps one daemon in the data folder. The watchdog
  has first use of the mount after a crash. It can finish an emergency
  closure even if a service starts immediately. Driver startup waits up
  to 90 seconds for exclusive control and exits if still blocked. Only
  a replacement that has recorded its checkpoint and received its own
  watchdog's acknowledgment for the same driver and endpoint can take
  over during the tracking interval. A failed boot, simulator or other
  mount leaves the original watch in place. See [restart checks](../recovery.md).
- **With a roof that may be closed** it parks and closes instead of only
  ending the tracking, by the same rules as [the daemon](#closing-the-roof-as-built)
  and through a worker of its own. The lease carries the roofs, and whether
  the daemon is closing one right now: then it does not wait for its minutes.
  A daemon that stops in good order in the middle leaves the rest to it too.
  A daemon that returns during parking waits for closure. Under a roof that is not known
  to be open it does not move the mount. If something fails, it at least ends
  the tracking, and tries again for an hour.
- **It does not ask the weather.** Without a daemon, a roof that may be closed
  is closed after the minutes, rain or not.
- **What it did** is in the journal, where the console shows it, and in
  `watchdog.log`.
- **Tried** with a simulated CEM120-EC2 on a TCP port, whose daemon was
  killed in the middle of a slew, was suspended, was started again, and was
  stopped in good order. The mount was out of reach at first in one of them,
  and the watchdog itself was killed in another.
  With a stand-in roof, the daemon was killed while the mount was tracking and
  while it was parking for the rain, and was stopped while the roof was
  closing. With ASCOM's simulated dome it was killed as the dome closed.
- **Still to do:** a real mount and a real roof; the computer's own end, which
  takes a watchdog in the power controller.

#### Real cameras, focusers and wheels as built

A rig can have only real equipment: the mount above, a main camera, a guide
camera, a ZWO EAF and an EFW. Nobody has tried PSF Capture with one.

- **Every device is connected by its owner's first look**, not before the
  daemon starts. One that is missing is lost, with its reason, and is tried
  again at first after a second and later every 30 s. Before this, the daemon
  did not start without its focuser, and never got back one it lost.
- **A camera that fails** is left alone for 5 s, as regain does. Then the
  same regain session starts another worker, since it knows how hard the
  cooler was working and goes on from there. An exposure that comes first
  does the same in its own way. A camera without a serial gets a new session.
- **Accessories** get a new worker, which only reads. A move that was cut off
  is uncertain, and is never sent again.
- **Gain, offset and cooling** are commands to the camera, checked against
  its limits before anything is written, and read back. `cool` is done once
  the cooler is on. An operation that has the camera refuses them, so the
  frames of a run are alike.
- **What was set is kept** in a file for each camera in the data folder. A
  paused run is resumed after a crash with the same gain, and cold. A daemon
  that ends in good order turns the cooler off and forgets the target:
  otherwise the next start would cool a camera nobody asked for.
- **`psf-capture devices`** discovers local hardware offline. ZWO's library
  opens every camera to name it, including one that is exposing.
  **`devices --running`** lists devices already owned by the daemon.
- **Two cameras of the same model** need their serials. Without them both
  would open the first.
- **Tried** with regain's simulators behind the real workers, and the
  simulated CEM120-EC2, with nothing from `--simulate`. Both cameras' workers
  and the wheel's were killed during a run of 16 frames, which got them back
  and finished. The guide camera's frames reach the guider, but regain's
  simulator has no stars in them, so guiding on a regain camera is unproven.
- **Since the trial**, Run can wait for stable cooling and set gain,
  binning and a region per step on supporting cameras. **End night** can
  warm the sensor gradually. Seiza can use focal length and pixel size to
  seed the scale. Field trials, white balance and USB speed remain open.

#### Setting up the rig as built

The **Equipment** page of the console, `PUT /api/v1/setup` and the agents'
`change_setup` say which equipment the rig has.

- **One place decides.** If the command line names any equipment, only that
  does, and the page shows it without letting anyone change it. Otherwise it
  is `setup.json` in the data folder, written whole or not at all.
- **Saved setups.** `GET /api/v1/setup/profiles` and `list_setups` return
  the local equipment and optics with a revision. `PUT` or `edit_setup`
  creates, updates or removes one entry in `setups.json` without changing
  the live rig. The file contains only names, typed setups and a revision.
  The configure role controls both files. Pairing, accounts, Live grants,
  focus history and automation stay with the daemon.
- **Compare before switching.** `POST /api/v1/setup/switch` and
  `switch_setup` take the name, revision and both reviewed setups. A stale
  comparison, unavailable network driver, missing worker or failed write
  leaves the current rig in place. A switch checks the listed INDI and
  Alpaca endpoints without connecting devices. Native USB discovery remains
  an explicit, disruptive scan. Unplugged devices follow normal retries.
- **A change makes a new rig.** A rig never changes once it is made, so
  everything that holds one stays as simple as it was. The daemon ends the
  old rig, makes the new one and serves it on the same port. The listener
  stays open, so nobody is turned away meanwhile. The event stream ends, and
  the console gets a fresh snapshot when it connects again.
- **It waits for nothing and interrupts nothing.** A change is refused while
  a device is busy or in use, or a run has not ended. A paused run would be
  lost with its rig. Device reservations, active routines and Guard plans
  also block a change. Ordinary commands cannot slip in during preflight.
  Stop and safety remain available.
- **Cameras that stay are kept cold.** Their settings outlive the old rig,
  and the new one cools them again. A camera of another model does not get
  them.
- **What is wrong is shown, not fatal.** If the file makes no sense, or
  regain's workers are missing, the daemon serves a rig without devices, and
  the page says why. Equipment that does not answer is not wrong: its device
  is lost, and is tried again.
- **A search needs the devices to itself**, since a camera that is open is
  not listed. The rig's own let go first, and connect again after it.
- **No path to a library.** ZWO's library is looked for beside the worker,
  then in N.I.N.A.'s folder. Naming another takes the command line, or an
  account that may change the equipment could have the daemon load any file.
- **Tried** with regain's simulated devices behind the real workers: found,
  set up, changed, and connected again after a restart.
- **Since the trial**, Setup supports named configurations, optics and
  ASCOM, Alpaca and INDI connections. Real equipment validation remains
  in [the field checklist](https://github.com/theatrus/psf-capture/issues/32).

#### Finding home as built

regain's position guard knows when a mount's count can no longer be
trusted, and refuses motion. PSF Capture adds the ways back, as three
commands to the mount.

- **`find_home`** searches with home sensors where the mount has them, even
  if its position is known. Without them it goes to where the mount
  believes home is, which the guard refuses once that is lost. The mount's
  state says which of the two it does, so the console offers only what will
  work.
- **`set_home` and `confirm_position`** take a person's word. They make the
  position assumed, not known. Confirming is all that a mount with neither
  sensors nor a home to set has, a ZWO for one. A frame's solution
  therefore shows how far off the mount was even when it is lost, though
  such a mount guides no solve and writes no header.
- **Find home** requires idle or paused runs. A claim covers the mount
  and its cameras. The owner polls the driver during the search, for up
  to five minutes, and requires two readings at least 250 ms apart with
  tracking off, no slew, home asserted and a credible position. A sensor
  search requires Known. A return by coordinates can remain Assumed.
  A lost reply, timeout, stop or interrupted restart blocks motion and
  resumption until recovery. The journal ties each attempt to the mount
  connection and command. **Set home** and **Confirm position** recheck
  the driver before clearing a failed attempt.
- **The console asks first** when the answer matters: before a lost mount
  searches, since nothing knows what is in its way, and before either of
  the others.
- **The journal** says when a position is lost, and when it is trusted
  again. A failed search is journaled with its reason, as a fault.
- **Nothing homes by itself.** After a crash the run stays paused, and
  resuming it is refused until the mount is found. Doing this unattended
  belongs to the start-up routine and its policy.
- **Tried on the simulated rig only.** Its daemon was killed in the middle
  of a run and the mount came back lost. After a search the run was
  resumed, centred its target again and took its missing frames.
- **Still to do** includes mechanical path modelling and automatic position
  confirmation by solving. Home movement still requires attended clearance.

### Policies, hooks and routines

**As built.** Local sequences describe exposures. Guard chooses plan
lights. Both use checked [routines](../routines.md) for supporting work.
The three kinds of control have separate jobs.

- **The session** decides what to shoot. It is goal-driven: the Director
  shared core chooses the next exposure from the program and the rig's
  actual state, and re-decides at every boundary.
- **Policies** decide when supporting work happens: autofocus on filter
  change, temperature change, elapsed time or HFR drift; dither cadence;
  recenter on drift; flip timing; what to do when guiding or solving
  fails. A policy is settings on the rig, with inheritance from PSF
  Guard's project and rig scopes where Director already defines it.
- **Routines** are named, ordered lists of
  operations with parameters: no loops and no conditions. Routines attach
  to hooks: session start and end, the seven Target Scheduler-style
  boundaries Director already uses (**Before Wait**, **After Wait**,
  **Before New Target**, **After Each Exposure**, **After New Target**,
  **After Each Target**, **After Target Complete**), and the unsafe and
  safe transitions. A routine can also be run by hand.

One owner per duty: the console shows whether autofocus, dither, flip and
shutdown come from a default policy, a rig setting or a routine, and
refuses a configuration that would do one twice. A routine cannot take
science frames outside the session's budget.

#### Cloud hold as built

Enable `cloud_guard` for a targeted sequence or managed plan. The
quality rules follow nina-field-kit's cloud guard. The daemon supplies
the clock and keeps the current hold, field and budget in its journal.
A new run cannot unpark to retry a previous run's field.

- **Reference.** The median of three star counts for the same target,
  filter, exposure and camera settings. It rises slowly toward better
  frames and never follows a decline.
- **Trips.** Three frames in a row under half the reference; three
  frames with no stars; the guide star lost for 30 s, or three times in
  300 s, not counting dithers and settling; two failed solves.
- **Hold.** Finish the frame, stop guiding, park. After 300 s the rig may
  try again, which is permission to try and not evidence of a clear sky.
  One bad frame in the trial holds again. Two frames in a row at 80% of
  the reference end the hold.
- **Budget.** One hour of holding in a night. When it is spent, imaging
  ends and the end-of-night routine still runs.
- **Resume.** Gates first: safe, roof open, the target above 20° and the
  horizon. Then unpark, center on the planned coordinates, restore the
  filter and restart guiding. A failed resume parks again, and clean-up
  never unparks.

The field key includes actual settings and dimensions. Only stationary
science lights feed star counts. Two consecutive failed solves during
centering also qualify. Missing catalogs, manually stopped guiding and
analysis failures are separate faults. The first successful trial sets
the comparison count if the sky vanished before a reference existed.
Neither trial saves a file, increments progress or reserves an upload.
The one-hour allowance applies per camera, between local solar noons.
Recovery requires a safe verdict, fresh readings without overrides,
and affirmative open readings for all configured roofs. A monitored
outdoor site can operate without a roof. No retry opens one.

### API and remote access

- **HTTP API** under `/api/v1`, with PSF Guard's response envelope and
  error type. A command carries an ID its sender made, so a retry is safe.
- **Event stream** (decided): Server-Sent Events at
  `/api/v1/events`. A client subscribes to topics (devices, operations,
  session, safety, frames, guiding, log) and receives a snapshot, then
  versioned changes. Each event's ID is the daemon's run and the rig's
  version, so the browser's own reconnect sends `Last-Event-ID` and
  resumes where it left off; a client too far behind, or holding an ID
  from before a restart, gets a fresh snapshot. Commands stay HTTP
  POSTs. SSE won over a WebSocket because traffic is almost all one way,
  it is plain HTTP through proxies and the tunnel, and reconnecting is
  built into the browser. A WebSocket would win only for commands or
  binary frames on the same connection, and frames go over HTTP anyway.
  PSF Guard's pages poll, at 15 s for live rig status; a rig console
  needs a guiding graph and an exposure countdown, so this transport is
  new.
- **Frames.** A preview of the newest frame, tiles for zoom, and raw
  regions, as binary over HTTP. A capture's images never change, so they
  cache by capture ID.
- **Accounts** follow PSF Guard's model: trusted loopback with no
  accounts, accounts with roles, API tokens, pairing codes. All of
  it is [built](#accounts-the-console-on-a-phone). PSF Capture
  adds a role split: **view**, **operate** (command equipment) and
  **configure** (devices, limits, safety). A safety override needs an
  interactive session, never a token.
- **MCP** at `/api/mcp`, as in PSF Guard: each tool calls back through the
  same router, so roles apply to an agent too. It is
  [built](#agents-the-mcp-server-as-built).
- **Command line.** `psf-capture status`, `devices --running` and `doctor`
  share `GET /api/v1/report` with the console. View access is enough.
  [`op`](../../README.md#control-a-sequence) lists and checks saved
  sequences, runs a name or JSON request, reports progress, and accepts
  pause, step, resume, end, focus and one-shot queue changes. Check and
  Show use View. Commands require Operate and are never retried
  automatically.
- **Reaching a rig.** On the local network, open the daemon's address.
  From elsewhere, [Guard Live](../live.md) tunnels to the rig through a
  relay beside PSF Guard and the optional Live panel link. The
  daemon keeps an outbound connection to its paired PSF Guard. PSF Guard
  signs the operator in and forwards HTTP, the event stream included, for that rig
  over it. The observatory opens no inbound port. PSF Guard carries the
  operator's commands and originates none, so its rule that it sends no
  hardware commands holds. The rig stays operable on its own network when
  PSF Guard is unreachable.

#### Starting with the computer as built

`psf-capture service install` has the computer start the daemon, and start it
again when it ends without being told to.

- **As whom.** As the person who installs it, not as an account of its own.
  It then has the data, catalogs, vendor libraries and rights to devices that
  it had when that person started it by hand.
- **Linux** has a systemd unit with `Restart=always` and no limit to how
  often. `KillMode=process` lets the mount's watchdog outlive the daemon.
- **macOS** has a launchd daemon with `KeepAlive`, and `AbandonProcessGroup`
  for the watchdog.
- **Windows** has a scheduled task, not a service. A service that runs as a
  person needs that person's password, and a task does not. Its first trigger
  is the computer's start. A second one, every minute, does nothing while the
  daemon runs, and so starts one that crashed. The scheduler's own restart
  setting is not used, since it is for tasks that could not be started.
  Without the password the task reaches no network drives.
- **A stop** is one the daemon hears of, and lasts until a start, also across
  restarts of the computer. The task scheduler can only kill a task, so there
  the daemon looks for a file.
- **Tested** in CI, which installs it, kills it, stops, starts and removes it
  on all three systems. No computer was restarted with it yet.

## Fault tolerance

| Failure | How it is detected | Response |
|---|---|---|
| A vendor SDK or COM driver hangs or crashes | Worker heartbeat; per-call deadline | Kill and replace the process, reopen the device, restore desired state and read it back. Retry the step if it is safe to repeat; otherwise mark it uncertain. |
| USB or network device disconnects | Device lost; failed call | Hold operations that claim it. Reconnect with backoff, restore desired state, resume. regain can also reset the USB device after repeated failures. |
| An exposure never returns | Deadline of exposure time plus the measured readout time | Abort and recover the device. regain rereads a frame the camera still holds. A lost long exposure goes back to the session. |
| A frame arrives short or corrupt | Size, dimensions and checksum checks | Discard and retake. Nothing is saved as a light. |
| The daemon crashes | The service manager | Reconcile saves and [check equipment](../recovery.md). An interrupted exposure is uncertain until a saved receipt proves completion. The independent mount watchdog can act while the host stays up. |
| The computer reboots or loses power | Compare [uptime and checkpoint time](../recovery.md#run) and inspect unresolved work. | Reconnect and poll. Any suspect position needs separate verification. A likely reboot during an interruption requires review. A recent time conflict suppresses automated stops, cooling restoration and native mount time setup. |
| PSF Guard is unreachable | Failed requests | Keep working inside the cached program's limits. Queue check-ins and uploads. Start nothing new after the authorization expires. |
| The disk is full or slow | Free-space floor before each exposure; write deadline | Hold and alert. |
| A plate solve fails | Solver result | Retry with a longer exposure, then a blind solve, then skip the target as the policy says. A lone failure does not stop the night. |
| The guide star is lost, or the guide camera stops | The guider's result for each frame; the camera's supervisor | Stop or keep the exposure per policy, pick a new star, restart guiding, and after the set attempts continue unguided, switch target or park. The guide frames around the loss are saved as evidence. |
| Autofocus gives a poor curve | Fit quality limits | Return to the previous position, retry once within a bounded range, then continue with a flag or hold, per policy. |
| The mount stops tracking, stalls in a slew or disagrees with the solve | Polling; slew deadline; solved position | Stop motion, then recenter on the planned target, not on the coordinates the mount reports. Repeated failure parks the mount and alerts. |
| The mount's position is suspect: it reconnected by itself, lost power, or reports state that contradicts itself | Checks after every reconnect (at home and slewing; parked and tracking); a motion command that timed out | Block motion. Do not sync, and do not park from a position that is only believed. Find home where the mount can, then solve and recenter on the planned target. If that fails, stop and alert. |
| A mount driver's process dies while a mount with no limits of its own tracks | Worker heartbeat; the watchdog's lease | Replace the worker, which reads the axes and then resumes or stops. If the daemon is down, the watchdog runs the driver's stand-alone stop. |
| A meridian flip fails | Pier side and solve after the flip | Block exposures, retry, then park. |
| The clock is wrong | Comparison with a second time source | Refuse automation and say why. |
| Clouds or an obstruction | Star count and background from analysis; weather sources | A quality hold: wait, switch or park as the policy says. |
| The console disconnects | (not a failure) | Nothing changes on the rig. |

Three rules sit behind the table. A retry has a budget, and exhausting it
moves to the next response, never to an endless loop. A recovered
operation is evidence of what happened, not permission to repeat it. And
every row above is a test: the simulators can inject each failure.

## Manual control, overrides and commissioning

The console is first a bench tool. A person setting up or debugging a rig
needs to drive each part directly and see exactly what it reported.

- **Device panels.** Each device has a panel with every capability its
  driver reports: connect and disconnect, each setting, each action. An
  inspector shows the raw properties, the driver and worker versions,
  recent calls with their timings, and errors as the driver gave them.
- **Run an operation.** For local sequences, **Check** previews the
  proposed frames, conditions, timing and equipment. **Step** takes one
  saved frame from pause, including the work it needs. Other operations
  have their own controls. A common schema for every operation is proposed.
- **[Equipment hold](../../README.md#equipment-hold).** Hold all pauses
  local sequences and the Guard plan. Finish frames waits for the
  current exposures. Stop frames interrupts scheduled exposures through
  a separate cancellation signal. Manual operations, safety and emergency
  Stop stay available. The rig journal restores the hold even if the
  daemon stops before writing the plan's pause. Release leaves each
  session paused. Resume checks the rig afresh.
- **Stop.** A control on every page aborts exposures and stops all motion.

Overrides are explicit, visible and temporary:

| Override | Effect | Ends |
|---|---|---|
| Pause at next boundary | The session finishes the current exposure, then waits. | When resumed. |
| Skip target | The session asks the core for other work. | After one decision. |
| Run now (autofocus, recenter, dither, flip) | Starts the operation at the next boundary, whatever the policy says. | After it runs. |
| [Pause rules](../../README.md#pause-rules) | Run shows the owner, reason and countdown for each paused AF trigger, automatic dither or drift correction. Manual actions stay available. | On release, expiry, run end or daemon restart. |
| [Reserve device](../../README.md#reserve-device) | The owner takes one device once current work finishes. Only runs using the device pause. | On release, expiry or restart. Resume runs separately. |
| Safety override | Ignores one safety source. | After a set time; never survives a restart. |

**Commissioning** turns "does this rig work" into runs with recorded
results. Each is an operation, so it is journaled and repeatable.

| Run | What it measures or proves |
|---|---|
| Device check | Each device connects, reports and obeys one harmless command. |
| Timing | **Devices → Timings** measures slew and settle, centering, filter swaps, focus moves and speed, rotation, autofocus, light readout and saving, and dithers. Export samples and review 90th percentile step times for PSF Guard's forecasts. |
| Focuser backlash and step size | Backlash in steps, from the shift between the vertices of an outward and an inward sweep; the approach direction and overshoot to use; whether the focuser compensates in firmware; a recommended autofocus step and exposure. See [Autofocus](#autofocus). |
| Filter offsets | Focus offset for each filter against a reference. |
| Pointing | [Pointing survey](../pointing-survey.md) checks a 12-field grid, measures pointing offsets with Seiza, and estimates cone and polar error. |
| Flip rehearsal | A meridian flip forced now, with recenter and guider recovery. |
| Mount drill | Pull the mount's cable, then cycle its power. Motion is blocked, the position is marked suspect, and recovery returns to the planned target. |
| Pointing model (10Micron) | [Model check](../pointing-survey.md#model-check) records reported and solved positions, timing, pier side and route. The console and CLI test an offline fit. Mount upload, backup and restore are pending [#97](https://github.com/theatrus/psf-capture/issues/97). |
| Guider | Calibration with its checks, then a dither and settle with measured settle time. |
| Guiding assistant | With corrections off, the star's fast motion, the drift in each axis and the Dec backlash, and from them recommended settings. Ported from PHD2's Guiding Assistant. |
| Safety drill | Trip each safety source and confirm the response, without waiting for weather. |
| Emergency routine | Stop the daemon and confirm the watchdog parks and closes. |
| Simulated night | Tonight's program on simulated devices, in accelerated time. |

### Setup routines

Some work is a person at the mount with a phone, turning knobs while the
daemon measures. These routines are operations like any other (journaled,
with claims, a plan and a Stop), but they are built around a live readout
and an operator who finishes them, not a measurement that ends on its own.

- **Three-point polar alignment.** The routine solves a frame, rotates
  the RA axis by a set angle and solves again, twice, then fits the axis
  the three solves turned around. It shows the altitude and azimuth error
  and which way to turn each knob. While the operator adjusts, it keeps
  exposing and solving, and the error updates on every frame. It works
  from plate solves alone, so it needs no view of the pole, and it runs
  on any mount that can slew in RA, by a regain driver, ASCOM or Alpaca.
  It records the error before and after. The N.I.N.A. plugin of the same
  name is the model.
- **Others of its kind**, as they are needed: focusing by hand with a live
  HFR or Bahtinov readout, framing and rotation by hand with the solved
  position against the plan, and balance checks from the mount's motor
  current where the mount reports it.

## Built-in features that replace N.I.N.A. plugins

PSF Capture has no plugin interface in its first releases. Each feature
below is a first-party module, tested with the rest.

| N.I.N.A. feature or plugin | In PSF Capture | Phase |
|---|---|---|
| Hocus Focus: star detection and autofocus | [Autofocus](#autofocus) and frame analysis | 2 |
| Hocus Focus: detection optimizer, step-size and exposure recommenders | Commissioning runs | 2 |
| Hocus Focus: Aberration Inspector, tilt wizard, motorized tilt adapters | Aberration inspector on Seiza's tilt analysis plus a per-star focus surface; tilt adapters through regain, which already drives the Wanderer ETA | 5 |
| PHD2, which a N.I.N.A. rig runs beside it for guiding | The built-in guider, ported from PHD2; see [Guiding](#guiding) | 0 to 3 |
| regain's N.I.N.A. plugin: capture recovery, mount recovery | Native: the device supervisor | 1 |
| Plate solvers; Seiza's N.I.N.A. solver plugin | Seiza in the analysis worker | 1 |
| Autofocus triggers | Autofocus policy | 2 |
| Meridian flip trigger and its variants | Meridian flip operation and policy; the core supplies the transit exclusion | 2 |
| nina-field-kit: safety monitor, cloud guard, autofocus above an HFR limit, temperature compensation, autofocus reference, mount health check, equipment snapshot, sky and twilight flats at the night's rotations | Safety supervisor, the quality hold, autofocus policy, mount health and recovery, the journal, Take flats | 2 to 4 |
| nina-field-kit's planned mount actions, designed but not built: Ensure tracking, Rehome, Recover mount and target, reconnect and verify | Native in the mount supervisor; see [Mount drivers in regain](#mount-drivers-in-regain) | 1 to 2 |
| Target Scheduler | PSF Guard's plans and the Director session | 3 |
| Framing assistant and sky atlas | PSF Guard's Framing view; the console has slew-to and a pointing view | 3 |
| Flat Wizard; SkyFlats; nina-field-kit's flats at the rotations the night used | Take flats, by panel or sky, per filter and rotation, with a slew to the sky's flattest point; Take darks | 3 |
| Sequencer add-ons and templates | Policies, hooks and routines | 3 |
| PSF Guard Sync plugin | Not needed: native upload and status | 3 |
| Advanced API and phone front ends | The API, the console's phone layout, MCP | 1 to 4 |
| Ground Station and other alert plugins; Chatstronomy | PSF Guard's alerts; Chatstronomy through the API | 4 |
| Night Summary, session history viewers, upload plugins | PSF Guard's catalog and night records; the upload queue | 3 |
| Connector, Shutdown PC, smart-plug and power plugins | Start up and Shut down; switch devices | 2 to 4 |
| GSServer, EQMOD and the vendors' ASCOM mount drivers, which a N.I.N.A. rig runs beside it | regain's mount drivers | 1 to 2 |
| 10Micron model builder plugin; MountWizzard4's model building | Pointing model run for 10Micron | 4 |
| Dome following | Follow dome | 4 |
| Three Point Polar Alignment | Three-point polar alignment, a setup routine | 2 |
| Livestack | Seiza's `LiveStacker` | 5 |
| Multi-camera synchronization | Coordinated dither across rigs | 5 |

### Autofocus

Seiza already holds the Hocus Focus star detector (versions 3 and 4), a
N.I.N.A.-parity detector, Gaussian and Moffat fits, and tilt analysis.
PSF Guard uses them to grade in-focus frames. PSF Capture fits the curve
and drives the focuser; [what is built](#autofocus-as-built) is below. The goal is to match Hocus Focus on the
same frames first, then on the same rig.

PSF Capture also owns what N.I.N.A. does around the plugin today:
backlash compensation, applying the filter's focus offset before the
start position is read, turning the focuser's temperature compensation
off for the run, pausing guiding, and the autofocus filter with its own
exposure, gain, offset and binning.

1. **A replay corpus before any engine.** Collect autofocus runs from real
   rigs: the frames, focuser positions, temperatures and the position
   Hocus Focus chose. Define the autofocus report format (JSON plus
   frames); it is also what PSF Capture stores for every run. The fork's
   run record is the starting point: a `metadata.json` with the settings,
   regions, results and detector version, the detections for each frame,
   one folder per attempt, and rejected outliers kept apart from points
   the final window left out. PSF Capture adds the approach direction,
   the overshoot, and any point measured without backlash compensation.
   A replay tool measures the frames, fits the curve and compares the
   result. The Hocus Focus fork's headless test app already evaluates
   golden sets and replays a run's fit point by point; it is the
   reference.
2. **Tune measurement in Seiza.** Each focus point keeps the fork's
   statistic: the median of the stars' HFR, with 1.483 × the median
   absolute deviation as its spread. Saturated stars are left out while
   at least 3 others remain, and a frame with fewer than 2 stars is a
   failed point. Frames at one position combine as a standard error of
   the mean. The gaps, each fixed in `seiza-stars`:
   - that statistic: a spread for each frame, which curve weighting
     needs, and pooling several frames per focus point;
   - the spread is the scatter between stars, not the uncertainty of the
     median (about √N too large), so the fork's reduced χ² only compares
     runs with each other; Seiza reports the median's own uncertainty;
   - defocused and donut stars: released in Seiza 0.73.2
     (`seiza-stars` 0.8.0), which PSF Capture now uses. It ports the fork's defocus-aware design
     as `HocusFocusParams::defocus`, off by default as in the fork, and
     adds one allowance the fork lacks: an evenly lit wide star is not
     too flat. Without that, the brightest defocused stars were the ones
     lost. On synthetic rings of 20 to 60 px radius it finds 96 of 96
     bright stars, not 6, with an HFR within 1%. It is untested on a real
     defocused frame, and reads low where a wide ring is much brighter on
     one side. Autofocus turns it on; measuring lights does not, as it
     loses 2 to 3% of the stars in focus;
   - a subframe path and timing targets for autofocus-sized frames;
   - presets for defocused frames; today's presets were tuned on in-focus
     frames for grading, and one turns off the blur that large defocus
     needs.
3. **Curve fitting.** Trend lines, parabola, and the hyperbola models with
   the fork's hybrid selection. The pieces to keep:
   - the tilted hyperbola as the default, with its skew held to
     |σ| ≤ 0.9 and its width to twice the sampled span, which stops the
     vertex running off on nearly straight curves;
   - selection: outliers are removed only where the models agree, an
     asymmetric model must beat the symmetric one in an F-test at 0.95,
     and the remaining models are ranked by the uncertainty of the
     vertex, then leave-one-out stability, reduced χ² and R²;
   - Huber reweighting on every fit, and a floor on each point's error of
     0.2 × the sweep's median, so no point weighs more than five times the
     median (a two-star point once pinned a fit at 1000 times);
   - the acceptance gates (R² or reduced χ²), checked on the final fit;
   - "no answer" never enters arithmetic: a trend intersection counts
     only when each wing has 2 points, the slopes have opposite signs and
     it falls inside the data, and the vertex is checked against the full
     measured range, not the trimmed window.

   This is generic math with no device code, in a crate of its own,
   `focus-curve`. PSF Guard could show and replay a run with it; whether
   it moves to Seiza for that is [open](#open-questions).
4. **The sweep** in `capture-focus`:
   - step size from the driver or the recommender;
   - a blind start that walks until both sides of focus are covered,
     with a cap on steps in one direction and one reversal; the cap
     resets while the best HFR keeps improving, so a long true descent
     from a far start is not reversed;
   - points taken in the approach direction (see Backlash, below), so
     only the first move overshoots;
   - a limit check on the position the focuser reports, not the one
     commanded;
   - the final fit on a symmetric window around the fitted vertex;
   - a bounded search: one retry around the calculated point, only when
     it lies within one span of the sampled range (the fork added this
     after a real run from 26867 to 13442);
   - a final HFR no more than 15% worse than the starting HFR;
   - restore on failure, each step with its own deadline: focuser,
     filter, temperature compensation, guiding.

   The next point is exposed while the last is measured, with no more
   frames in flight than the stopping rule can wait for.
5. **Backlash**, in the focuser's owner thread, so every move gets it,
   not only autofocus. N.I.N.A. has two models, and both have traps
   (read for behaviour; its source is MPL-2.0):
   - Overshoot passes the target by the In or Out amount and comes back.
     With one amount set, every move ends from the same side. With both
     set, the final side flips with the move's direction. Near either
     end of travel it skips the overshoot without a word.
   - Absolute adds steps on each reversal and reports a virtual position.
     The offset resets at a limit and is lost on reconnect, and the first
     reversal after connecting is not compensated.

   Hocus Focus does no compensation of its own. Its seed points step
   inward and its extension steps outward, so its curve depends on
   N.I.N.A.'s setting. PSF Capture takes one approach direction and one
   overshoot amount, so the both-set trap cannot be configured. Near a
   limit the sweep shrinks so the overshoot fits, or the point is marked
   uncompensated. The last direction is part of the focuser's state:
   after a reconnect it is unknown, and the first move takes up the
   slack. A focuser that compensates in firmware (the ZWO EAF and Oasis
   SDKs have a setting) is not compensated twice.
6. **Policy.** Triggers, filter offsets and temperature. Three pieces
   carry over from nina-field-kit:
   - an absolute HFR ceiling, checked before each light frame, that runs
     autofocus once and fails, not loops, when the fitted HFR is still
     above it;
   - temperature compensation after each frame, in signed steps per
     degree, skipped while the focuser is busy, the rig is unsafe or the
     focuser compensates by itself;
   - a saved autofocus reference (position, temperature, filter) that
     moves the focuser to the predicted position before the next night's
     first run.
7. **Recommenders**, as commissioning runs:
   - step size: the half-width where the fitted HFR reaches 3 times its
     minimum, divided by 3.5, with growth capped at 1.5 × the sampled
     half-span per run; it settles in about 3 runs;
   - exposure: enough for SNR 10 on the 20th-brightest star, at most 4
     times longer per run and 30 s in all;
   - a quality score for each run, the vertex uncertainty over the step
     size, taken from the fork's detection optimizer, for the console and
     the autofocus policy.
8. **A simulator** that renders star fields with defocus and aberrations,
   as the fork's camera simulator does, so the engine runs in CI. Its
   defocus model, HFR = √(HFR_min² + (κ·Δ)²) with κ from the f-ratio,
   pixel size and step size, is the starting point. PSF Capture's
   simulated focuser also has backlash, which the fork's lacks, so
   approach-direction faults show up in CI.
9. **Acceptance.** Replay parity on the corpus, then nights on a rig
   beside Hocus Focus.

Deferred: the fork's detection optimizer wizard, and runs over several
regions of the frame, which belong with the aberration inspector in
Phase 5.

Hocus Focus is MPL-2.0. Code ported from it keeps that licence file by
file, so ported fits sit in a crate of their own, as PSF Guard keeps
`ts-planner` apart.

#### Autofocus as built

A run can be started, watched, cancelled and stopped from the console's
Focus page or the API.

- **The curve** (step 3) is fitted by `focus-curve`: four hyperbolas,
  Hocus Focus's choice between them, its outlier rule, and its window
  around best focus. Its own classes were compiled and run on 25 curves,
  one from a real report. On all of them `focus-curve` chooses the same
  model and the same outliers, and best focus agrees to 0.002 of a step.
  N.I.N.A.'s other curve settings, the parabola and the trend lines'
  crossing, are not offered as answers.
- **The sweep** (step 4) measures the stars where the focuser is, then
  walks in the direction the focuser approaches from, so that only the
  first move overshoots. It goes on until each side of focus has the
  points asked for, moves to the curve's lowest point, and measures again.
  If the stars there are more than 15% larger than at the start, or best
  focus lies outside the points but within one span of them, it tries once
  more around that place. It fails when R² is below 0.7, after 8 steps one
  way without a smaller star in both directions, and after 60 points.
- **Two ways to end it.** **Cancel** puts the focuser back where it
  started, and so does any failure. **Stop**, or **Abort** on a device in
  use, ends the run at once and leaves the focuser where it is, because
  Stop means that nothing moves.
- **It has its devices to itself.** The camera, focuser and filter wheel
  refuse every other command but an abort, and say what is using them.
  This is the first claim. `capture-ops` will take it over with the other
  operations.
- **Its frames** are of a type of their own, `focus`. They are measured
  with the defocused-star settings, every one of them, and are not solved.
- **Its files.** Each run has a folder in the image folder, with every
  frame as FITS and a `run.json`. The report has the run as the journal
  has it, the approach direction, the overshoot, the points skipped for
  want of room to overshoot, and for each frame its file, what it was for,
  the focuser's position and temperature, and its measurements with up to
  100 stars. It is written however the run ends, unless the daemon itself
  dies; then the frames are there without it. This is the report format of
  step 1, except that it does not name the detector's version. A test
  measures a saved run's files again and gets the same measurements and
  the same curve.
- **Files never stop a run.** This is the one exception to "save the frame
  first": what a run is for is focus, not its frames. When the disk is
  full or fails, the run goes on and says what was not saved.
- **PSF Guard's importer** takes only lights, so focus frames in the image
  folder do not reach it.
- **It can start by itself** (part of step 6), for each camera that has it
  set. Four triggers: another filter than the last run's; the focuser this
  many degrees warmer or colder; the lights' HFR this many percent larger;
  so many minutes since the last run.
  - *When.* They are looked at before each light that is to be saved, and
    at no other time. Nothing moves while nobody takes lights, and a client
    that loops exposures needs to know nothing: its light waits. This is
    the session's boundary check, in the exposure command until there is a
    session. Lights wait one at a time, in order.
  - *HFR.* The median of the last three lights against that of the first
    three after the run, so one bad frame starts nothing. Only lights of
    one filter and exposure are compared, from at least 5 stars. A light
    still being measured counts for the next one. A restart begins with
    new first lights.
  - *HFR limit.* Check the last saved light in native pixels. After one
    attempt at AF, keep a failed verification on hold across Resume and
    restart. Require a measurement or a new verification before continuing.
  - *Temp moves.* Optionally use the signed steps per °C from a verified
    focus. Apply once before the next saved light. Use the reference
    filter as the origin of any enabled offsets. Check motor position,
    fresh probe data, travel, clearance, driver compensation and stops
    again under the equipment claim. A manual move supersedes the reference.
  - *Use reference.* A matching setup, path, filter and motor position
    allow a predicted starting point for AF after restart or six hours
    idle. Expire measurements after 30 days. Always verify by sweeping.
  - *Without an HFR limit.* The light is taken at the old focus,
    and the triggers count from that run too, or a cloud would start one
    before every light. A run that was stopped, or could not put the
    focuser back, does not count, since focus is off: the next light
    starts another.
  - *Stop* refuses the light that waits, and those behind it. **Cancel**
    only ends the run.
  - *An optional run that cannot start*, for example with the focuser disconnected,
    is written to the journal, and the light is taken without it.
  - *Settings.* They hold the run's own settings, not the last run's, so
    an experiment by hand does not change the night. The journal keeps
    them until the rig has [its settings file](#rig-state-events-and-the-journal).
- **Its report** is one record in the journal: the settings, every point,
  which ones were left out and why, the curve and the outcome. It is there
  after a restart. A run that the daemon did not live to finish is shown as
  failed, with the position it started from; nothing moves by itself.
- **Where it differs from Hocus Focus:** the sweep's direction; at the end
  of travel it uses the points it has; the window around best focus is
  chosen again from all points each time it is fitted; and the fits use a
  least-squares solver of our own, not ALGLIB.
- **Tried on the simulated rig only,** where it finds best focus within 25
  steps from either side, with 40 steps of backlash, in both approach
  directions. In a sweep of 100-step points there, HFR went from 3.77 to
  1.90 px in 31 s, with exposures of 2 s. The simulated blur is Gaussian. No run has been made
  with a real focuser or on real defocused stars.
- **Filter offsets.** The operator can measure 2–5 pairs per batch,
  inspect the median shift and scatter and then enable the table. Manual,
  queued and triggered sweeps focus through the reference. Other filters
  use the reference position plus the measured shift. Capture checks the
  original wheel, slots, focuser and final position before every light.
  A restart discards the live reference position and keeps the measurements.
  Off-axis guiding holds for focus and settles before the next light.
- **Backlash.** Pause first. On the active filter, run 2 or 3 pairs of
  monotone outward and inward sweeps. Allow the larger of two steps or
  the configured overshoot beyond both wings to take up slack. Bypass
  only Capture's overshoot during measurement. Verify every position
  and restore the start with the configured approach. The reported shift
  is the mean outward vertex minus inward vertex. The uncertainty combines
  pair scatter and both fits' errors in quadrature. Each fit uses the
  largest of vertex uncertainty, leave-one-out scatter and half a motor
  step. Reject unbracketed or flat curves, drift over 1 °C and scatter
  exceeding one third of a step. Suggest the steadier approach, keeping
  the configured direction on a tie. Round shift plus twice its uncertainty
  up to whole steps for overshoot. Withhold it when firmware correction is
  on or unknown, the shift is within twice the uncertainty, or the upper
  estimate reaches the preload. Firmware status is operator supplied.
- **Suggestions.** The verified AF check frame or nearest retained point
  in each survey leg supplies the SNR of Seiza's 20th brightest star.
  Scale exposure by (10 / SNR)², bounded to a fourfold change and at most
  30 s. With fewer stars show the upper bound and flag the missing signal.
  Find the fitted half-width at 3× minimum HFR, cap each side at 1.5×
  the measured half-span and divide by 3.5. For pairs report the median
  settings and worst vertex uncertainty as a fraction of step size.
  Suggestions never change the equipment or automatic policy.
- **[Replay](../focus-replay.md).** A read-only command compares recorded
  FITS frames and fitted positions with a saved run or an external reference.
  CI covers synthetic FITS and the measured points of one real report.
- **Focus files.** Review recorded frame counts and bytes per sweep.
  A Configure user can protect evidence or preview up to 20 completed
  sweeps. A one-use confirmation covers only the verified files and
  expires after five minutes. Keep the journal and reports. See
  [retention checks](../focus-replay.md#manage-focus-files).
- **[Focus surface](../focus-replay.md#inspect-focus-across-the-sensor).**
  Replay with `--field` measures individual stars across each saved sweep.
  The fitted plane reports gradients in focuser steps. Reject ambiguous
  matches, weak coverage and unstable fits. This issues no device commands.
- **Still to do** are approved real-frame replays against Hocus Focus.

## The console

### Run as built

[Run](https://github.com/theatrus/psf-capture/issues/2) opens on the active camera.
**Now** and **Next** sit beside the latest frame and progress.
**Sequence** sets up a run. **Manual** lets the operator intervene.
**Setup** groups device, mount, focus, guiding, plan and safety settings.
**Journal** lists actions, files and alerts. The bell shows new holds,
failures, safety changes, recoveries and completed runs in this tab.
Opt-in browser alerts use the authenticated event stream after its initial
snapshot or the end of a replay. Sign-out clears the list. A separate
[daemon webhook](../alerts.md) is off by default. The page list below describes
the original design.

### Recommendation

**Decided: a web console, served by the daemon, built with PSF Guard's
frontend stack.** React, TypeScript, Vite, the same theme tokens, tests
with vitest and Playwright.

| Option | For | Against |
|---|---|---|
| Web console served by the daemon (chosen) | Opens on a phone at the telescope, a laptop at home or the rig's own screen with nothing to install. Reuses PSF Guard's theme, image zoom, sky canvas, account model, generated types and browser tests. The rig serves the pages, so they match the daemon. | Needs a push transport and frame delivery that PSF Guard's pages do not have. |
| Native GPUI application, as PSF Studio | The fastest local canvas, HDR and colour management. | No browser, phone or remote path. Needs the Zed fork and separate surface work per platform; SDR only on Linux. Studio's own record found that rendering speed did not decide native against web: HDR, colour management and brush latency did, and an operations panel needs none of them. |
| Grow PSF Guard's Live panel into the console | One application. | Ties rig control to PSF Guard's releases and uptime. A rig must be operable with PSF Guard unreachable. |

Setup work happens at the telescope: polar alignment, focusing,
collimation, checking a flip. A phone in the hand is the device for that,
and only a web console reaches it.

Other capture systems show what to avoid. Where a remote view was added
to a desktop program, state lives in the window, the fallback is a remote
desktop, and a modal dialog can stall a night. The systems built headless
first, INDIGO's server with its web panel and Skotiq's Rust core with a
browser dashboard, serve a web interface from the process that owns the
equipment.

### How the three interfaces relate

- **PSF Guard › Rigs › Live** stays the fleet view: every rig, what it is
  doing, tonight's plan. On a PSF Capture rig it tunnels in to that rig
  with the [Live relay and dashboard link](../live.md). The tunnel
  forwards the rig's own pages and event stream. Every address in the
  console is relative to its page, so the tunnel can serve it under any
  path.
- **The PSF Capture console** is one rig, with full control.
- **PSF Studio** edits pictures and is not part of operations. The console
  can hand it a frame.

To keep the first two looking like one product, **(decided)** move the
shared pieces of PSF Guard's frontend into an npm package both consume:
the theme tokens, the image viewer and zoom hook, the pixel readout and
the WebGL sky canvas. PSF Guard already consumes one such package for
solver overlays.

The optional [desktop indicator](../recovery.md#tray-shortcut) runs
separately from the service. It shows activity, safety holds and restart
times, and opens Run in a browser. Browser and rig alerts handle notifications.

### Pages

| Page | Shows and does |
|---|---|
| Overview | What the rig is doing and why, what is next, safety, the newest frame, HFR and guiding trends. |
| Devices | Connection, each device's panel and inspector, worker health. |
| Image | Expose and loop; the frame with stretch, zoom, star overlay and statistics; recent frames. |
| Mount | Pointing on a sky view, slew and center, jog, park, limits, pier side, time to the meridian, and whether the position is trusted or suspect. |
| Focus | Focuser moves with live HFR, autofocus runs and curves, filter offsets, the aberration inspector. |
| Guiding | Guider state, the graph in arcseconds and pixels, the star's image and profile, calibration and its checks, dither, pulses by hand, and the settings under PHD2's names. |
| Session | Pairing, the program, each decision and its reason, hooks and policies, pause, skip and stop. |
| Operations | Run any operation; dry run and step mode; the journal with outcomes. |
| Commissioning | The guided runs and their recorded results. |
| Safety | Sources and their ages, responses, overrides, the emergency routine. |
| Settings | Devices, optics, site, limits, policies, routines, files, accounts. |

Every page carries the safety banner, the automation hold and **Stop**.
Layouts are designed for a phone first, then widened.

## Delivery phases

Each phase ends with something a person can use, and an exit test.

### Work tracker

[GitHub Issues](https://github.com/theatrus/psf-capture/issues) tracks implementation and verification.
The issues below link back to the design. Proposals still need a decision.

| Area | Work |
|---|---|
| [Run](https://github.com/theatrus/psf-capture/issues?q=is%3Aissue+is%3Aopen+label%3Arun) | [Plan pause](https://github.com/theatrus/psf-capture/issues/5) · [Queued actions](https://github.com/theatrus/psf-capture/issues/6) · [Saved runs](https://github.com/theatrus/psf-capture/issues/7) · [Loop](https://github.com/theatrus/psf-capture/issues/43) · [Check and step](https://github.com/theatrus/psf-capture/issues/41) · [End limits](https://github.com/theatrus/psf-capture/issues/8) · [Drift correction](https://github.com/theatrus/psf-capture/issues/9) |
| [Cameras](https://github.com/theatrus/psf-capture/issues?q=is%3Aissue+is%3Aopen+label%3Aequipment) | [INDI](https://github.com/theatrus/psf-capture/issues/1) · [Alpaca](https://github.com/theatrus/psf-capture/issues/12) · [ASCOM COM](https://github.com/theatrus/psf-capture/issues/13) · [Step settings](https://github.com/theatrus/psf-capture/issues/14) · [Cooling](https://github.com/theatrus/psf-capture/issues/15) |
| [Mount](https://github.com/theatrus/psf-capture/issues?q=is%3Aissue+is%3Aopen+label%3Aequipment) | [Polar alignment](https://github.com/theatrus/psf-capture/issues/16) · [Motion limits](https://github.com/theatrus/psf-capture/issues/17) · [Flip rehearsal](https://github.com/theatrus/psf-capture/issues/18) · [Rotation](https://github.com/theatrus/psf-capture/issues/19) |
| [Focus](https://github.com/theatrus/psf-capture/issues?q=is%3Aissue+is%3Aopen+label%3Afocus) | [Off-axis guiding](https://github.com/theatrus/psf-capture/issues/20) · [Filter offsets](https://github.com/theatrus/psf-capture/issues/21) · [Sweep replay](https://github.com/theatrus/psf-capture/issues/22) |
| [Guiding](https://github.com/theatrus/psf-capture/issues?q=is%3Aissue+is%3Aopen+label%3Aguiding) | [Star loss](https://github.com/theatrus/psf-capture/issues/23) · [Star profile and pulses](https://github.com/theatrus/psf-capture/issues/44) · [Darks and defects](https://github.com/theatrus/psf-capture/issues/45) · [Calibration policy](https://github.com/theatrus/psf-capture/issues/46) |
| [Imaging](https://github.com/theatrus/psf-capture/issues?q=is%3Aissue+is%3Aopen+label%3Aimaging) | [Full resolution](https://github.com/theatrus/psf-capture/issues/10) · [Frame history](https://github.com/theatrus/psf-capture/issues/11) · [Flats](https://github.com/theatrus/psf-capture/issues/24) · [Write recovery](https://github.com/theatrus/psf-capture/issues/25) · [FITS headers](https://github.com/theatrus/psf-capture/issues/26) |
| [Safety](https://github.com/theatrus/psf-capture/issues?q=is%3Aissue+is%3Aopen+label%3Asafety) | [Source limits](https://github.com/theatrus/psf-capture/issues/27) · [Cloud hold](https://github.com/theatrus/psf-capture/issues/28) |
| [Remote](https://github.com/theatrus/psf-capture/issues?q=is%3Aissue+is%3Aopen+label%3Aconsole) | [Rig check](https://github.com/theatrus/psf-capture/issues/39) · [Live tunnel](https://github.com/theatrus/psf-capture/issues/29) · [Session access](https://github.com/theatrus/psf-capture/issues/30) |
| [Validation](https://github.com/theatrus/psf-capture/issues?q=is%3Aissue+is%3Aopen+label%3Avalidation) | [Browser tests](https://github.com/theatrus/psf-capture/issues/31) · [Bench checks](https://github.com/theatrus/psf-capture/issues/32) · [Fault tests](https://github.com/theatrus/psf-capture/issues/33) · [Director scenarios](https://github.com/theatrus/psf-capture/issues/34) · [Guard grades](https://github.com/theatrus/psf-capture/issues/40) · [Plan handoff](https://github.com/theatrus/psf-capture/issues/42) |

### Phase 0: foundations and spikes

- The workspace, CI on Windows, Linux (x64 and ARM64) and macOS, and a
  contributor guide that adopts PSF Guard's writing and change rules.
- `capture-types`, `capture-device` and simulators for camera, mount,
  focuser and filter wheel.
- A daemon skeleton: rig state, event bus, journal, API, event stream, and a
  console shell that shows live device state.
- regain: network links, the mount motion model and the shared mount
  crate, with a design record in regain's own repository.
- The guider, which starts here and runs beside every later phase:
  tomoshibi, the synthetic guide frames and mount, star finding
  and star choice, the six plain algorithms, and a reader for PHD2
  guide logs. It needs no device and no daemon.
- Spikes, each with a written result:
  1. regain: take a frame and move a focuser through embedded
     `regain-core`, on Windows and Linux.
  2. Alpaca: drive the ASCOM simulators with `ascom-alpaca` on all three
     operating systems; time a 60 MP ImageBytes frame and measure its
     memory.
  3. ASCOM COM: a prototype of the host calls a COM simulator, in 32 and
     64 bit, and survives a forced hang. Reach the same simulator on a
     second computer through ASCOM Remote, as the remote fallback.
  4. Director: the core and ledger run a canned program on the simulated
     rig, offline.
  5. Console: the event-stream store and PSF Guard's image viewer show a
     simulated frame on a phone.
  6. Mount: a ZWO AM driver in regain connects, sets time, slews and
     parks, against a wire-level simulator and then one real mount.
  7. Guider: PHD2 on a desk reads a folder of synthetic frames through
     its simulator camera, and its measurements are recorded. The
     recorder for guide frames runs on one rig for a night.

Exit: one executable on three operating systems shows live simulated
devices in a browser, and open questions 1 to 7 are answered. The
guider finds synthetic stars within a stated error of their true
positions, and Hysteresis and ResistSwitch return PHD2's pulses from a
rig's guide log within the log's rounding.

#### Spike 1 result: regain

Done with regain's simulators on Windows; CI runs the same tests on
Linux and macOS. Real hardware is still to do.

- **What runs.** `capture-driver-regain` drives a camera through
  `regain-core`'s camera session, and a ZWO EAF and EFW through their
  `regain-device` workers. Each sits behind capture's driver trait, on
  its own owner thread. regain's simulated ZWO camera (960 × 640, SDK
  backend), EAF and EFW pass four tests through the owners. The EAF
  test includes a backlash move. `psf-capture run --regain-simulate`
  shows all three in the console, and `--regain-camera`,
  `--regain-focuser` and `--regain-wheel` name real ones.
- **The worker is a second executable.** regain starts its worker by a
  fixed name, `regain-device`, from a folder its caller names. So
  `capture-driver-regain` builds its own `regain-device` at the pinned
  regain revision. It carries only ZWO cameras (SDK and Direct USB),
  the EAF and EFW, USB recovery and the mounts, and it always speaks the same wire
  version as the session. This is the one exception to one executable
  with subcommands. Keep it: the vendor SDK code stays out of the
  daemon's binary, and the cost is one more file to install. regain
  could take a worker path instead, if a single binary ever matters.
- **Async under sync.** regain's calls are async; capture's drivers
  block. Each regain device owns a tokio runtime with one thread and
  blocks on it from its owner. A runtime without its own thread would
  leave a worker's diagnostic output unread between calls, and a chatty
  worker would stall on a full pipe. Connecting runs on a thread of its
  own, because the daemon's caller is async.
- **Timing**, in a debug build: a 0.5 s exposure answered in 1.08 s and
  a 2 s exposure in 2.59 s, including star measurement on the owner
  thread. An EFW slot change took 213 ms, mostly regain's 200 ms settle.
  The simulated EAF moves at once.
- **Deadlines.** An exposure's length now adds to its device's command
  deadline. An accessory acknowledges a move when it starts; the driver
  waits for the end, so one backlash leg finishes before the next
  starts. It waits up to the worker's own limit per leg, plus a margin:
  610 s for the EAF and 70 s for the EFW.
- **Workers end with the daemon.** On Windows, killing the daemon took
  its three workers with it, through regain's kill-on-close job. Not
  yet checked on Linux.
- **Gaps for Phase 1.**
  - *(Done after spike 5.)* An exposure held its owner, so an abort
    waited behind it. See [Stop](#stop-reaches-a-running-command).
  - An accessory worker that regain retired after an unanswered request
    stays lost until a supervisor restarts it, and there is no
    supervisor yet. The camera session reconnects by itself on the next
    exposure.
  - *(Done after the FITS files.)* Frames were measured on the owner
    thread. See [The analysis worker](#the-analysis-worker).
- **Still to do:** a real camera, EAF and EFW on a rig, in a release
  build, on Windows and Linux.

#### Spike 5 result: the console

Done in a desktop browser at a phone's size, on simulated devices. The
daemon served loopback only at the time;
[accounts](#accounts-the-console-on-a-phone) came after.

- **What runs.** The daemon serves a React app from its own binary. Three
  pages exist: Devices, with each device's controls; Image; and Journal.
  Image shows the newest frame of simulated and regain cameras, with the
  star finder's stars circled. A new frame replaces the last one without
  a flash and keeps the zoom, so a run of exposures can be watched at one
  star.
- **The viewer.** PSF Guard's `useImageZoom` works unchanged, with its
  tests, for wheel, pinch, pan and keys. It, and the theme tokens, are
  copies of PSF Guard's at `9a788d38` until the shared npm package
  exists. The viewer around the hook is new, on the pattern of PSF
  Guard's calibration frame viewer.
- **[Field](https://github.com/theatrus/psf-capture/issues/79)** opens
  Seiza's nine-region HFR map in Run and History. It includes unsaturated
  stars beyond the 100 shown in the overlay. A region needs three stars
  to count toward spread or curvature. Tap any cell to inspect it with
  native tiles. Older measurements without a field map still display.
- **[Stack](../live-stacking.md)** registers matching saved run lights
  with Seiza in a dedicated preview worker. Both local sequences and
  Guard goals can use it. **Single** restores the full frame controls.
  Pause, step, manual exposures and focus stay available.
- **The event store.** One store holds the rig from the event stream. The
  browser reconnects by itself after most breaks. The store covers the
  rest: an answer that ends the browser's retries, and a phone that slept
  while its connection died. While the stream is down, the console says
  that what it shows may be old. It came back by itself after the daemon
  was killed and restarted.
- **A frame's name holds the daemon's run.** Frame numbers start again
  with the daemon, so a number alone would let a browser show a cached
  frame from before a restart. The address is
  `frames/{run}-{sequence}`, with the run from the event stream's IDs.
- **Previews.** A stretched JPEG of at most 2048 pixels a side opens first.
  On zoom, the console requests the visible tiles as lossless 8-bit PNGs
  at native resolution. Both live and saved preview routes accept `x`, `y`,
  `width` and `height` in sensor pixels from the top left, up to 2048 per side.
  `color=true` uses the Bayer layout. Tiles share a full-frame stretch and
  include neighbouring pixels for interpolation. A newer exposure invalidates
  old live tile requests. Saved tiles use the verified file.
- **Measuring is the slow part.** The star finder took 0.9 s on the same
  26 MP frame and 2.1 s on the 61 MP one, then on the camera's owner
  thread. It has since moved to
  [the analysis worker](#the-analysis-worker).
- **Stop** is one request, `POST /api/v1/stop`. The daemon tells every
  mount, focuser and camera at once, and reports success only when all of
  them confirmed it. It halted a simulated slew partway, 46 ms after the
  request.
- **A crash keeps Stop.** React takes the whole console off the screen
  when any part throws while drawing. A page that crashes now leaves the
  header and the other pages working. If what surrounds the pages
  crashes, Stop stays on its own.
- **Another site's page cannot command the rig.** Loopback does not stop
  a browser on the same computer, so the daemon refuses a command the
  browser marks as sent for another site.
- **Building.** The daemon builds without Node and then serves a page that
  says so. CI lints, tests and builds the console, then tests the daemon
  with it inside.

#### Stop reaches a running command

An owner runs one command at a time, so an abort used to wait for the
move or exposure it was meant to end. Now the abort raises an interrupt
first, and drivers watch it wherever a command waits.

- **Measured on simulated devices.** Stop or Abort took 23 to 48 ms
  during a focuser move, a simulated exposure and an exposure through
  regain's camera session. The next command on each device then worked.
- **Cameras** end the exposure and discard the frame. regain's session
  stops the camera and keeps its worker, so nothing reconnects.
- **An EAF** is halted from the thread that follows its move, which then
  waits until it is at rest and reports where. If the halt is not
  confirmed, the move is uncertain. Backlash compensation starts no
  further leg, and forgets the direction it last moved in. The halt is
  tested against a scripted EAF, because regain's simulated one moves at
  once.
- **A filter wheel** cannot stop between two slots, so Stop leaves it to
  reach the slot.
- **Every client sees what a device is running**, whoever started it. The
  console offers Abort on that device, and holds back its other buttons.
- **Shutting down** ends running commands the same way.
- **Still to do:** a real EAF and a real camera.

#### Accounts: the console on a phone

The daemon serves the network once it has an account. Without one it
refuses to listen anywhere but loopback.

- **Roles.** View reads; operate also commands, Stop included; configure
  also sees and changes the equipment. One check in front
  of the API decides: a read needs view, anything else needs operate, so
  a new route is covered without asking. The setup's routes ask for
  configure themselves, to read it too, since it says where the rig is. The console offers a view
  account no controls.
- **Everyone signs in once there is an account**, on loopback too. A
  proxy or the tunnel arrives from loopback, so trusting it would let the
  network in.
- **Sessions outlive a restart.** A daemon that crashes at night does not
  ask for a password in the dark. A session lasts 30 days. The cookie
  holds a random secret, and the daemon keeps only its SHA-256.
- **A session follows its account.** The `psf-capture users` commands
  write the accounts file, and the daemon reads it when it changes. A new
  role holds at once. A new password or a removed account ends every
  session, and an open event stream within 5 s.
- **Guesses.** Passwords have at least 12 characters and are hashed with
  Argon2. All clients together get five attempts, then one every two
  seconds.
- **Pairing.** A signed-in device shows a QR code that signs a phone in
  to the same account, without a password. The code is 128 random bits,
  works once, holds for 5 minutes, and only an account's newest one
  counts. It sits behind the `#` of the link, so no request or log
  carries it. The link uses the address the page came from, or the
  computer's address on the network for a page opened on that computer.
  With several networks that may be the wrong one, so the panel names it;
  opening the console at the right address first fixes the link. The
  paired phone has a session of its own, which outlives a sign-out on the
  other device and ends with a new password.
- **Other sites' pages.** Browsers send `Sec-Fetch-Site` only over HTTPS
  or on loopback, so over plain HTTP the daemon compares the page's
  origin with the address it called. Without accounts it also refuses a
  host name that is not loopback's, which a page elsewhere could point at
  this computer. A reverse proxy has to pass on the `Host` it was sent.
- **Not encrypted.** On a local network the console is plain HTTP, so
  someone on that network could read the password or the cookie. A
  certificate the daemon made itself would show a warning on every phone.
  An HTTPS proxy, a VPN or, later, PSF Guard's tunnel covers the rest.
- **Sign-ins.** A browser can list and revoke its account's other
  sessions by an independent random handle. The daemon stores a coarse
  browser and platform label. Revocation wakes open event streams.
  A token cannot list sessions or sign out a person.
- **Attribution.** Direct commands carry the account and optional token
  label through the hardware queue. Higher-level controls record the
  accepted action separately from automatic work. A private router
  extension identifies MCP calls. The journal holds no authentication
  headers, pairing codes or session IDs. Older commands remain unattributed.
- **Outstanding field check.** Pair and revoke a physical phone.

#### Agents: the MCP server as built

`/api/mcp` has 23 tools that cover the whole API, so that an agent can work
on a rig that is somewhere else.

- **Through the same router.** A tool sends an API request with its caller's
  own credentials, in the same process, as PSF Guard's do. No check exists
  twice. A test reads the list of routes and fails for one without a tool.
  Only signing in and out and pairing a phone have none.
- **No sessions.** Each call stands alone, over streamable HTTP with JSON
  answers. A daemon that restarts breaks no agent's connection, and a proxy
  needs nothing set.
- **Waiting.** MCP has no use for a stream of the rig's events: agents do not
  act on what they did not ask for. So two tools listen to the event bus for
  the length of a call. `wait` returns when an operation ends, a run took
  another frame or a device is idle. `get_events` returns the events since
  the last call, with the event stream's own IDs, so nothing is missed. Most
  clients end a call after a minute or more, so both return after 50 s unless
  told otherwise.
- **Commands** wait as long, and then go on by themselves.
- **Short answers.** Lists of stars and guide steps are cut to 20, with their
  number. The whole rig is about 2 kB when idle.
- **Saved files** are listed by `list_captures`. Use `record.issued`
  in `get_capture` to see a file, its header data and available results.
  The same view role applies to both live and saved frames.
- **Pictures.** MCP crops up to 2048 pixels per side use native pixels.
  Larger views use the overview. Both accept `color` on Bayer cameras.
- **The log.** The daemon keeps its last 5,000 lines in memory, and serves
  them at `/api/v1/log`. The journal says what happened, the log more often
  why. It needs the operate role, since a line can show what somebody typed.
- **API tokens** are made on the rig, with `psf-capture users token`. The
  accounts file keeps their SHA-256. A token has a role of its own that can
  only be less than its account's, and may end by itself. It makes neither a
  session nor a pairing code, so a stolen one ends when it is revoked.
- **The bridge**, `psf-capture mcp`, is an MCP server on standard input and
  output that passes calls on to a daemon. It is for programs that cannot
  open an address. It keeps its tools when the daemon restarts.
- **Tried** through the bridge with a token, on the simulated rig on the same
  computer: centring, autofocus, a run, looking at a frame, Stop while
  another call waited, and a daemon that restarted.
- **Still to do:** a rig that really is elsewhere; an agent for a whole
  night and the account or token behind each command in the journal.
- **Browser checks.** CI runs Chromium and WebKit with desktop and phone
  viewports against the served console and a simulated rig. It checks a
  test frame, native zoom, an active run, a queued sweep, paused equipment
  changes, saved-frame review and recovery across a daemon restart.
  A physical phone remains part of field acceptance.

#### Frames on the disk

An exposure is done once its frame is on the disk. The camera's owner
checks the disk, takes the frame, saves it and journals the file. The
frame is measured after that, [elsewhere](#the-analysis-worker).

- **Whole or absent.** The file is written under a temporary name in its
  own folder, flushed, and then renamed, so a crash leaves at most a
  `.part` file. A name that is taken gets a number; nothing is replaced.
  The SHA-256 is taken as the file is written.
- **A failed save fails the exposure**, and says that the frame was
  taken. The frame stays in memory, to see, until the next.
- **Free space** is checked before the exposure starts, 2 GB unless set.
  A disk that cannot say how much is free is let through.
- **Saving is the default**, for the API too. A frame only to be looked at
  says so. Light, dark, flat and bias are told apart from the start,
  because a dark filed as a light is hard to find later.
- **Light path.** The rig says which devices each camera looks through, so
  a guide camera's frames do not claim the main camera's filter. For now
  the rig is built with this; it belongs in the rig's settings.
- **The header is silent rather than wrong.** The filter and the focuser's
  position are read before and after the exposure, and left out if they
  differ. A mount whose position is unknown gives no coordinates. One
  that only assumes its position does give them, as N.I.N.A. would.
- **Coordinates** go from the mount's J-now to J2000 through SOFA's
  routines, checked against a published apparent place, in
  `capture-astro`.
- **Times.** `DATE-OBS` is when the exposure started. For a regain camera
  it is regain's own time, taken as it starts the exposure it returns, so
  a retry does not shift it.
- **Measured.** On a development computer a 61-megapixel frame, 122 MB,
  was saved in 0.2 s, and the next exposure waits for no more than that.
- **Headers** include configured site and optics, target, and available
  Director and guider values. A storage timeout pauses the run. On restart,
  journaled staged files are checked against their size and SHA-256 before
  publication. The final extension identifies the Seiza decoder even when
  recovering a temporary file from a previous setup.
- **Retry save** reuses the latest local failed exposure, its capture-time
  metadata and the original journal ID. A responsive disk can use the
  normal retry budget without taking another exposure. A paused run stays
  paused on a manual retry and counts the receipt once. The owner rejects
  stale requests and never retries a staged, pending or managed delivery.
  The next exposure or a restart replaces the in-memory copy.
- **Still to do** are the [field trials](https://github.com/theatrus/psf-capture/issues/32).

#### The analysis worker

Finding the stars in a 61-megapixel frame takes more than a second. That
happens in a process of its own, while the camera takes its next frame.

- **One worker for each camera.** It is the daemon's own program, run as
  `psf-capture worker` at the camera's first frame and kept for the next.
  Frames go to it through a pipe and measurements come back as JSON. A
  slow main-camera frame does not hold up the guide camera's.
- **Only the newest frame waits.** When frames come faster than they can
  be measured, those between are not measured. They are still saved.
  Autofocus's frames are the exception: each is measured, and a run is
  never more than one frame ahead.
  Memory holds at most three frames for a camera: the newest, one being
  measured, and one waiting.
- **Results arrive by themselves.** A camera's state has `last_frame`, and
  beside it `last_analysis`, which names the frame it is about. The
  console shows "Measuring" until the two agree, and never draws one
  frame's stars over another.
- **A worker can fail without harm.** One that crashes costs the
  measurements of the frame it had, and that frame says so. One that
  takes longer than 10 s, plus 1 s for each megapixel, is killed. The next
  frame starts a new one. A frame is not tried twice, since it may be the
  cause.
- **It ends with the daemon**, because its input does. Windows starts
  the image workers at normal priority. Focus, pointing and frame quality
  can all wait for analysis. Each analysis process uses at most four Rayon
  threads, previews and stacks two each. Each pool also respects half the
  logical CPUs (at least one) and a lower `RAYON_NUM_THREADS`. On Linux each
  worker increases its nice value by ten before processing frames.
- **Measured** in a release build, with 61-megapixel frames saved one
  after another: an exposure of no length was done, and saved, every
  0.25 s, against 2.4 s before. Of six frames, the first and the last
  were measured, then still with the guider's star finder.
- **Previews** use a separate pair of workers started on demand. Each
  request takes a slot before loading a saved frame or holding live pixels.
  Camera, History, guide-star and dark views use Seiza for the stretch and
  Bayer phase. A native tile carries its pixels, a one-pixel border on a
  colour sensor and at most 262,144 samples for the full-frame stretch.
  A deadline or crash ends that request. A new request replaces the
  worker, independently of the camera's analysis process.
- **Measurements** made after saving go to the journal with their frame
  ID. The file is already hashed and may already be with Guard.

#### Measuring stars

Frames are measured with Seiza's port of Hocus Focus 4's star detector,
`seiza-stars`, with the selected telescope class. Only focus frames
use the defocus options. The guider's star finder did this at first; it is
made for a dozen stars on a small sensor, and stays with the guider.

- **What it gives:** the number of stars and of saturated ones, the
  background, the noise of a pixel, and the stars' half-flux radius
  (HFR). A frame's HFR is the median of its stars', with 1.483 × the
  median absolute deviation as its spread. Saturated stars are left out
  while 3 others remain. This is the statistic
  [autofocus](#autofocus) asks for.
- **A hundred stars are named one by one,** the brightest, with place,
  HFR and signal. The console circles them. The counts and the HFR come
  from all of them. The camera's state is sent at each change, and
  thousands of stars would weigh it down.
- **Colour frames** are turned into brightness first, as for solving. A
  star is saturated if any of its colours is.
- **Measured** in a release build, on two real 61-megapixel frames: 1.4 s
  and 1.1 s, against 4.9 s for the guider's finder on the first. It found
  2819 and 1275 stars, not 12, with an HFR of 1.84 and 1.85 px. The same
  frames read as colour took as long. With 2 × 2 binning for detection it
  took 0.4 s, but found a quarter of the stars or fewer and an HFR of 2.6
  px, so it is off.
- **What it measures well.** On synthetic stars of a known size, an HFR
  from 1.9 to 3.8 px was right to 8%, and 39 of 40 stars were found.
- **What it does not.** Smaller stars are mostly rejected, by the
  detector's floor of 1.2 px, and those left read too large: an
  undersampled guide camera may show few. Larger ones read too small: 6.3
  px read as 5.5 and 10 px as 7.4, with fewer found, and none at 31 px.
  Of 25 stars drawn as donuts, 7 were found at a radius of 4 px and none
  from 8 px. So a frame far from focus can say that it has no stars. Near
  focus, the simulated focuser's sweep gives a clean V, from 4.1 through
  2.0 to 5.0 px. Autofocus's frames are measured with the detector's
  defocus settings, which find [the larger ones](#autofocus).
- **Star detection** under Optics sets Seiza’s Standard, Wide field or
  Long focal length preset for the main camera. Solves and bin changes
  leave it fixed. The worker, in-process detector and focus replay use
  the same Hocus Focus 4 preset. Frame statistics, the image’s `PSFSTAR`
  keyword and the run report record the choice.

#### Solving frames

Every light is solved after it is measured, in the same worker, with
Seiza. A camera's state has `last_solve`
beside `last_analysis`, and it names its frame in the same way.

- **First solve.** Seiza estimates the scale from the effective focal
  length in Optics, the camera's unbinned pitch and the actual exposure
  binning. A measured scale on the same camera, optics and readout mode
  takes precedence, adjusted for binning. A crop preserves the scale.
  Without readout data only equal dimensions can reuse a measurement.
  The cache lasts until the worker owner or daemon restarts.
- **Fallback.** Seiza can search the whole sky with its blind index.
  With a trusted mount position, nine scales from 0.27″ to 9.5″ a pixel
  are also tried there, even if an initial estimate was wrong. All
  attempts share one deadline.
- **What it gives:** the centre in J2000, the scale, which way is up,
  whether the image is mirrored, and how far from the centre the mount
  said it pointed. That offset is only shown.
  [Centring](#centring-as-built) uses the solution. Trusting the mount's
  position again is an operation of its own.
- **Measuring goes first.** A solve is skipped while a newer frame waits,
  and stops after 10 s, or 20 s until the camera's scale is known. So the
  newest light is always solved in the end, and a cloudy one delays the
  next frame's measurements by no more than that.
- **Catalogs** are the ones Seiza or PSF Guard installed, or in the folder
  `--catalogs` names. Without them a frame says why it was not solved,
  and one installed later is found at the next frame.
- **The simulated cameras see the real sky** when a catalog is there: its
  stars, where the simulated mount points, 3′ off as a real mount might
  be.
- **Measured** in a release build. Two real 61-megapixel frames solved in
  0.11 s each, blind, with 573 and 580 stars matched. A hint in the wrong
  part of the sky added about 3 s. Solving finds its stars with a detector
  of its own, which takes 0.02 s and does not measure them.
- **Small fields at the pole.** Of 60 simulated frames over the sky, 27′
  to 43′ wide, 57 solved blind, and all 60 with the scale and position
  known. Blind solves at the pole, where a mount starts, fail at some
  scales and exposures and not at others, even with 170 stars. The range
  of scales is there for this: with it, all of 24 frames at the pole
  solved, in up to 10 s. Polar alignment will meet this too. It is to be
  looked at in Seiza.
- **History** links the solution and measurements to the exposure in the
  journal. The original FITS or XISF file keeps its receipt hash.
- **Mount → Refraction** estimates optical lift for a target or a
  geometric altitude. The controller keeps its own refraction settings.

### Phase 1: the bench console

- Every backend, device panels and the inspector, the supervisor with
  desired state.
- Expose, loop, cool and abort; FITS files with headers; the newest frame
  with stretch, zoom, star overlay and statistics.
- Solve a frame. Move the focuser with live HFR. Change filter. Slew, jog
  and park.
- regain's ZWO AM and iOptron mount drivers, with mount health and the
  trusted and suspect states.
- The guider's core, complete on synthetics: the transform, calibration
  and its reuse, the guide loop with multi-star guiding, backlash
  compensation, dither and settle, and the guide log in PHD2's format.
- The guide camera on the bench: loop, the chosen star with its
  profile, and guide pulses by hand.
- The operations engine with claims, the journal, dry run, step mode and
  **Stop**. Accounts and roles.

Exit: on a real rig, a person does an evening's manual work from a phone
and a laptop. A real mount slews, tracks and parks through a regain
driver, with no ASCOM driver installed. Killing a regain worker or the
COM host during an exposure recovers without restarting the daemon.
Restarting the daemon leaves every device as configured. In CI, on the
synthetic mount, the guider calibrates, guides, dithers and settles
within stated limits.

### Phase 2: operations and safety

- Center with rotation, Autofocus, Meridian flip, Start up and Shut
  down, and the policies that trigger them.
- The setup routines, three-point polar alignment first; see
  [Setup routines](#setup-routines).
- The guider on real equipment: the guide camera, pulses through the
  mount drivers, darks and the defect map, recovery after a flip, and
  the Guiding page. The PHD2 client, for comparison nights.
- The safety supervisor, commissioning runs, and recovery after a daemon
  restart. The supervisor [exists](#safety-as-built) for monitors and roofs.
- The fault-injection suite covers every row of the fault table.
- Seiza: the autofocus measurement work.
- regain: the Sky-Watcher driver for equatorial mounts, the 10Micron
  driver, and the Telescope type in its Alpaca server so PHD2 can reach
  a native mount on comparison nights. Recovery of a suspect mount to
  the planned target. A Sky-Watcher rig is for attended use until the
  watchdog exists in Phase 4, because that mount has no limits of its
  own.

Exit: simulated nights with injected faults end safe, with a consistent
journal. Autofocus matches Hocus Focus on the replay corpus. On the sky,
autofocus, centering and a flip succeed. The mount drill passes on each
mount family that has a real mount to test. The guider matches PHD2 on
the log and frame corpora. On the sky, in alternating blocks on one rig
and target, its RMS is no worse than PHD2's by a margin set from that
rig's own PHD2 logs.

### Phase 3: managed acquisition

- PSF Guard: the shared wire-types crate, the new execution mode, the
  typed status report, and the tunnel from **Rigs › Live** to a rig.
- The session executor and Director client: pairing, equipment reports,
  program, workloads, receipts, check-in, status and uploads; offline
  work and reconciliation. [Implementation](#carrying-out-a-plan-as-built)
  includes target, light and wait hooks.
- Hooks and routines, ad hoc runs on the executor, flats and darks. A
  [local run](#exposure-runs-as-built) shares [checked routines](../routines.md)
  with managed plans.
- The guider: predictive PEC with its tests, and the guiding assistant.

Exit: the Director plugin's 13-scenario host matrix passes against PSF
Capture on simulators. PSF Guard's Live view shows a PSF Capture rig with
no N.I.N.A. plugin. One unattended night on the sky produces frames that
PSF Guard grades and counts.

### Phase 4: observatory and remote

- [Attended opening and dome following](../roof.md), protective closure,
  weather and [attended power switches](../power.md).
- The watchdog and emergency routine, with each mount driver's
  stand-alone stop.
- The [10Micron model check](../pointing-survey.md#model-check). Hardware writes require verified backup and restore.
- Start at sign-in for Windows rigs with COM drivers. [Local updates](../service-updates.md)
  preserve the stopped job and the previous release. The
  installers for Windows, systemd and launchd pin the selected data path and
  [verify its journal](../recovery.md#missing-disk) before equipment opens.
- [Rig alerts](../alerts.md), confirmed local copies, upload limits and the optional tray shortcut.

Exit: a 72-hour accelerated soak with random faults leaves no stuck
operation and no leaked claim. A remote rig runs a week unattended,
including a forced daemon kill and a power-cycle drill.

### Phase 5: extras, in order of demand

Capture supports aberration inspection, live stacking, INDI, a local
tray shortcut and moving-target guiding. Remaining work includes
coordination across rigs, planetary capture on AutoPierCam's ground,
Sky-Watcher alt-azimuth mode, PEC and auto-home, and iOptron's oldest
dialect. Adaptive optics is deferred.

Phases 2 and 3 can overlap: the session executor can be built against
simulators while the real operations mature.

## Testing

- **State machines under virtual time.** Operations, the supervisor, the
  safety ladder and the session run on a clock the test controls.
- **Simulators with a synthetic sky.** The simulated camera renders stars
  from Seiza's catalogs at the simulated mount's pointing, with a
  focus-dependent PSF, drift and cloud, so solving, autofocus and
  centering run on real pixels in CI.
- **Fault injection.** Each row of the fault table is a scenario. regain's
  workers already simulate faults. nina-field-kit's Alpaca fault suite is
  the model, and is ported: a raw TCP server that can send broken framing
  (delays, drips, stalls, truncation, resets, bad chunks, bad JSON),
  driven by scenario files. Its tests run in three layers, and PSF
  Capture's do too: state machines on a fake clock, real sockets with
  fast timings, and real-time runs with default timings plus a soak. Each
  run keeps its scenario, both sides' logs and the result as evidence.
  The mount protocol simulators follow the same pattern over serial and
  TCP.
- **Director.** The core's golden decision fixtures; the plugin's host
  matrix run against PSF Capture; PSF Guard's Director browser tests
  against a simulated PSF Capture rig.
- **Autofocus replay** on the corpus, in CI.
- **Guider**, in CI. On synthetics: frames with known star positions
  through star finding, and calibration, closed-loop guiding and dither
  on the synthetic mount in virtual time. On recordings: PHD2 guide
  logs through the algorithms, recorded guide frames through star
  finding, and predictive PEC's own cases.
- **Console.** vitest, and Playwright against a simulated daemon, in
  Chromium and WebKit.
- **Hardware.** Use the [backend checklists](../bench.md) and
  `psf-capture bench --json` with saved IDs. Record attended results
  and acceptance nights in [#32](https://github.com/theatrus/psf-capture/issues/32).
- **Soak.** Accelerated nights with random faults.

## Open questions

Draft 2 settled three of draft 1's questions: mounts get regain drivers,
ASCOM COM is the direct fallback on Windows with Alpaca bridges for
another computer, and PSF Guard's Live panel tunnels to each rig. Draft
3 made guiding essential and proposed the guider as a port of PHD2.
Draft 4 records the owner's decision: the port is a hard requirement,
tested on synthetic data in parallel with the rest of the work.

1. **Console.** Decided: a web console, served by the daemon and sharing
   a package with PSF Guard.
2. **No sequence editor.** Do policies, hooks and routines cover what you
   use sequences for? (Recommended.)
3. **Shared crates.** Git dependency on PSF Guard pinned by revision
   (recommended to start), published crates, or PSF Capture as a second
   workspace inside PSF Guard's repository, as Studio is?
4. **Guiding.** Decided: the guider is a Rust port of PHD2's core, a
   hard requirement, tested on synthetics in parallel. Still open: keep
   a small PHD2 client for comparison nights? (Recommended.) Which rigs
   can supply PHD2 guide logs and a night of recorded guide frames for
   the corpus? Predictive PEC is available as a guide setting.
5. **Mount order and hardware.** ZWO AM, iOptron, Sky-Watcher, then
   10Micron, with iOptron's V3 dialect first (recommended)? Which of the
   four can sit on a bench for acceptance, and which iOptron generations
   do the rigs use? Can you supply 10Micron's current command document,
   which is behind its sign-in?
6. **GSServer.** It is GPL version 3 or later and regain is Apache-2.0.
   Write the Sky-Watcher driver from Sky-Watcher's command set, reading
   GSServer for behaviour only? (Recommended.)
7. **Device ownership.** Embed `regain-core` in the daemon (recommended
   first), or run devices in a hub host that outlives a daemon restart?
   regain's hub has that shape, but it has no telescope class and is
   still in acceptance. Spike 1 embedded `regain-core` with simulators;
   see [its result](#spike-1-result-regain).
8. **Autofocus and guiding code.** Curve fitting is in PSF Capture for
   now, in an MPL-2.0 crate with no dependencies. Should it move to
   Seiza, so that PSF Guard can use it? The guide star finder in tomoshibi
   beside the rest of the port (recommended), or in `seiza-stars` with
   Seiza's other detectors?
9. **Standalone use.** Decided: ad hoc runs only. PSF Guard plans.
10. **Remote paths.** [Guard Live](../live.md) checks the signed-in user
    against the rig's grants for this pairing. Guard readers are capped at
    view. Guard writers may operate if granted. Configure, local accounts
    and safety overrides stay on the rig.
    `doctor` warns when a mount, roof or enabled safety source uses a
    bridge outside loopback. The report excludes network addresses.
11. **Roof.** PSF Capture commands the roof; the Director plugin never
    does. Agreed? Under an unsafe sky, should a suspect mount find home
    and then park, as proposed?
12. **Licence and targets.** Apache-2.0 as PSF Guard? Is ARM64 Linux a
    first-class target?
13. **Mounts in regain.** A shared `regain-mount` crate that
    `capture-astro` also uses? A mount worker that stops slews and
    pulses when its parent goes away, and a Sky-Watcher worker that also
    stops tracking? A stand-alone stop in each driver for the watchdog?
    (All recommended.)
