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
- ASCOM and INDI report **Assumed** position. The drivers cannot confirm
  encoder history. **Setup** can block motion at assumed positions.
  Without a reported pier side, pier-specific limits block motion.
- Check the reported destination after a connection loss. PSF Capture
  does not retry a missing slew or pulse reply. A new command requires
  a fresh status read.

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

The Windows daemon ran against INDI 1.7.5 and ASCOM Alpaca Simulators
v0.4.0 in Linux. Each simulated mount accepted tracking, slew, guide,
abort, park and unpark. With the grace period at zero, killing the
daemon mid-slew left both simulators stopped. Separate clients verified
tracking off. Tests also cover a late tracking restart, handoff to a
new daemon and refusal to park under a closed roof.

These checks used software simulators. Record actual mount, pier and
roof results under [#32](https://github.com/theatrus/psf-capture/issues/32).
