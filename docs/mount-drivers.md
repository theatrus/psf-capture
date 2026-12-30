# Mount drivers

In **Setup** choose **Hardware**, enable **Mount** and choose the
driver. Use **regain** for a native connection. For **Alpaca** or
**INDI**, select the device on its server. On Windows, **ASCOM** lists
[local drivers](ascom.md). Enter the site's latitude
and east longitude. Verify site, time, park position and limits in
the mount's own controller before moving it. The bridges leave these
settings alone.

- **Mount** shows only supported controls. A manual ASCOM slew needs
  **Track** first. **Slew & centre** requests tracking through the
  normal safety checks. A parked mount needs **Unpark**.
- ASCOM and INDI normally report **Assumed** position. The drivers cannot confirm
  encoder history. **Setup** can block motion at assumed positions.
  Without a reported pier side, pier-specific limits block motion.
- Check the reported destination after a connection loss. PSF Capture
  does not retry a missing slew or pulse reply. A new command requires
  a fresh status read. An interruption also requires a [position check](#verify-position).

## Mount memory

Capture and the watchdog use the same Regain file for a given make,
address or serial port, and baud setting. Changing the site, camera or
setup name keeps that file. Changing the mount connection selects a
different file. Verify the mount again if you replace the controller at
the same address.

- Keep `mount-<make>-<connection>.json` and the adjacent `.connection`
  file together. Keep the `.site` record with them where present. Older
  `mount-<make>.json` files stay untouched.
- Start with **Find home** on a sensor-equipped mount or check the
  physical position independently before **Confirm position**. A new or
  missing file starts at **Unknown** unless the mount reports absolute
  encoders. Confirmation alone cannot relocate a lost axis.
- **Check mount memory** means the file is damaged, has no binding or
  belongs to another connection. Stop tracking and check the disk and
  files. Restore a matching pair or restart with a new file and verify
  the position. Capture allows stops while the record is in doubt.
- `--mount-state FILE` selects a dedicated file. Use a fresh path for a
  different mount, an unbound older file or a simulator. A simulated
  mount uses no file by default.

## Site and clock

Native controllers that accept both site and time receive the configured
site and computer time while stopped. Capture saves the pending change
before sending either command. The adjacent `.site` file records the
connection, location, time and whether both commands were acknowledged.
An acknowledgement alone cannot measure the controller's clock error.

* Capture leaves a moving or tracking controller alone. A matching,
  completed setup is required to keep using it.
* A computer clock behind the restart record, a failed journal read or
  two failed setup attempts can leave the mount on hold. Use **Run →
  Check mount**. Choose **Abort** for a slew, then **Stop tracking**.
  Check the controller, site, computer clock and data disk. Reconnect
  with the mount stopped and review the restart before continuing.
* A watchdog connection never sets the clock. It checks the same site
  record before using park. A stop on a broken link uses this path too.

Self-timed mounts such as 10Micron keep their own site and time. ASCOM
and INDI also leave these settings to their driver.

## Earth rotation

Check **Setup → Devices → Rig check → Earth rotation** for the data
loaded when Capture started. **Measured** and **Predicted** refer to
[Bulletin A](https://maia.usno.navy.mil/products/bulletin-a).
**UTC estimate** means there is no usable sample at this instant. The
rig can work offline.

```sh
psf-capture earth --update
psf-capture earth --from /media/usb/finals2000A.daily
psf-capture earth --at 2026-12-30T03:00:00Z --json
```

Use **one** update method, then restart Capture when the rig is idle.
Add `--data-dir PATH` for a custom folder. Only `--update` contacts
[USNO](https://maia.usno.navy.mil/products/daily). For offline transfer
choose [finals2000A.daily](https://maia.usno.navy.mil/ser7/finals2000A.daily).
The command without update options inspects the file on disk. Compare
its SHA-256 with `psf-capture status --json` to check which copy is active.

Capture validates the [daily records](https://maia.usno.navy.mil/ser7/readme.finals2000A),
rejects gaps and older coverage, and replaces the file only after a
successful check. It interpolates adjacent UTC days, keeping any leap
second at the boundary. A prediction at either end makes an interpolated
value **Predicted**. Outside the covered dates it uses UTC and zero pole
offsets.

Local sidereal time uses UT1. Geometric sky coordinates include the
pole offset following the [SOFA astrometry conventions](https://www.iausofa.org/s/sofa_ast_c.pdf).
A controller's own hour angle stays authoritative where supplied. This
file never updates controller firmware, its Earth tables or the host
clock. Use the controller's own updater for a 10Micron.

## Refraction

Use **Mount → Refraction** to check the effect of local conditions. Enter
a geometric altitude from 5° to 90°, or set a target above it and select
**Target**. The target option uses the configured site, coordinates at
the time of the check and the Earth rotation data shown in the result.
Press **Estimate** again for a new reading.

Enter station pressure in hPa (200–1100, or 0 for vacuum), air temperature
in °C (−80 to 60), relative humidity in percent and wavelength in nm
(300–2500). Use pressure at your site. A sea-level weather report will
overestimate lift at elevation. The inputs are manual and stay on this
page. For example, 830 hPa, 10 °C, 50% and 550 nm at 30° give 82.2″
of lift and an observed altitude of 30.0228°.

The estimate uses the optical model from
[SOFA astrometry](https://www.iausofa.org/s/sofa_ast_c.pdf). Below
15°, conditions along the line of sight make it less reliable. Leave
refraction to the mount if it applies a correction. This check sends
no device commands and leaves J2000 solutions, slew coordinates,
horizon checks and safety limits unchanged.

## Verify position

**Run → Verify position** opens **Mount**. Stop motion and tracking.
If the driver has no tracking control, use its controller. Check the
actual axes, pier side and cable clearance. Compare the reported RA
and Dec with an independent reference at the mount. If it lost count,
restore the reference using the controller's documented procedure.

After three consistent stopped readings, choose **Verify position**.
Confirm only if the readings match the rig. Capture reads the mount once
more. **Confirm position** keeps the driver's position **Assumed**. It
writes no coordinates to the controller. A failed reference check or a
lost connection restarts the count.

A bridge needs this check after a process loss, an unexpected disconnect,
an uncertain motion reply, conflicting state or shutdown during motion.
The hold belongs to this driver and endpoint. Changing setups or
restarting during review preserves the reason and time. Samples must be
at least a second apart. A gap over five seconds restarts the count.
Until confirmation, motion, park, pulse guiding and sky exposures are
blocked. Abort and tracking off remain available.

For a restart, return to **Run → Review → Recheck**. Review the rest of
the equipment before **Use current**. Resume the paused run separately.
A targeted run centres on its requested target again. A run without a
target relies on the operator for framing.

## Protocols

[INDI](https://docs.indilib.org/drivers/standard-properties/) requires
`EQUATORIAL_EOD_COORD` and `TELESCOPE_TRACK_STATE`. A slew also needs
abort support and confirmed `ON_COORD_SET` **Track** mode. A tracking
switch can stay busy throughout normal tracking. The bridge reads the
coordinate and park properties separately to detect slewing. Pulse
guiding needs both timed guide axes. The configured longitude supplies
local sidereal time.

[ASCOM](https://ascom-standards.org/newdocs/telescope.html) uses
asynchronous slews and topocentric or J2000 coordinates. Capture
converts J2000 at the driver boundary. Unknown reference frames
are rejected. V4 snapshots can omit values. The adapter reads missing
properties individually. Guide rates are displayed as a fraction of
sidereal when both axes agree.

## Crash checks

A separate watchdog takes over after the daemon exits unexpectedly.
It stops a slew and observes the tracking grace period set in Setup.
At the end of that period it checks for tracking resuming after abort.
For a roof requiring clearance it checks for three fresh reports of a
stationary, parked mount with tracking off before commanding closure.
A missing park capability or unconfirmed park blocks that closure.
The watchdog checks the original journal, unresolved home searches
and the bridge connection before parking or trusting an existing park.
An interrupted bridge cannot establish clearance. The watchdog can
still stop motion and close a roof configured to clear every position.
Provide independent protection for power loss and a mount that cannot
park.

The Windows daemon ran against INDI 1.7.5 and ASCOM Alpaca Simulators
v0.4.0 in Linux. Each simulated mount accepted tracking, slew, guide,
abort, park and unpark. With the grace period at zero, killing the
daemon mid-slew left both simulators stopped. Separate clients verified
tracking off. Tests also cover a late tracking restart, handoff to a
new daemon and refusal to park under a closed roof.

These checks used software simulators. Record actual mount, pier and
roof results under [#32](https://github.com/theatrus/psf-capture/issues/32).
