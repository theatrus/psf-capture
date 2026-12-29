# Windows ASCOM

Use **regain** for a supported native device. A local Windows driver
can also connect through **ASCOM**. The rig computer needs the driver
and a signed-in Windows desktop. The browser can run on a phone.

1. In **Setup**, select **Hardware**, enable the device and select **ASCOM**.
2. Select **Find**. Pick the registered camera, telescope, focuser,
   filter wheel, rotator or [flat panel](flat-panel.md). Choose the bitness the driver supports.
   One camera can serve only one role, even when registered twice.
3. If needed, choose **Driver setup** and finish on the rig. The
   manufacturer's window opens there. Configure an assigned driver by
   ending the run, removing that assignment and saving first.
4. Choose **Save & connect**. Check **Devices**, take a **Test frame**
   on **Run**, then save a light and reopen it in **History**.

**Find** reads registrations without activating a device. Both selection
and activation check class, ProgID and bitness. The configure role is
required. The rig rejects driver setup during a run or a competing edit.
Drivers can run code as the signed-in user. Install only trusted drivers.

## Startup

`psf-capture service install` uses the Windows
[interactive token](https://learn.microsoft.com/windows/win32/api/taskschd/ne-taskschd-task_logon_type)
when the saved rig uses a COM driver. Use `--at-sign-in` to choose that
mode before Setup. Reinstall an existing boot task with this flag when
switching to COM. Keep the session signed in while observing. A task
without an interactive session cannot use the local COM host.

## Local driver or ASCOM Remote

| | Local ASCOM | [ASCOM Remote](https://download.ascom-standards.org/docs/RemoteInstConf.pdf) |
| --- | --- | --- |
| Driver location | Same Windows desktop as the daemon | Windows computer running Remote Server |
| Selection | Registered class, ProgID, 32 or 64 bits | **Alpaca**, server address and device number |
| Transport | Private child pipes | HTTP on a trusted network |
| Camera pixels | Checked single plane, 16-bit rows | [ImageBytes](imagebytes.md) or bounded JSON |
| Driver hang | Capture terminates its own helper | Capture times out the request. Recovery of the server belongs to its operator |

The Windows build compiles the two helpers with the .NET Framework
compiler. The daemon embeds them and starts one helper per assigned
driver. Its [apartment thread](https://learn.microsoft.com/en-us/windows/win32/com/single-threaded-apartments)
pumps Windows messages. A separate pipe worker lets the owner enforce
timeouts. The host reads [ImageArray](https://ascom-standards.org/newdocs/camera.html)
by column and emits rows in strips. Invalid pixels or short transfers
discard the frame. Seiza writes and reopens the FITS files.

A missing action reply is **uncertain**. Check the fresh device state
before another move or light. The next connection starts a new helper.
A replacement camera has to be idle and match the reported model,
geometry, mode and control ranges. The owner restores verified gain,
offset and cooler requests from this session. It never restores one-frame
overrides or repeats the exposure. This does not restart a manufacturer's
separate COM server or prove that physical motion stopped.

## Checks

- `cargo test -p capture-driver-ascom --locked` on Windows exercises
  two isolated STA hosts, abort, an unresponsive shutter call alongside
  another exposure, driver exit, invalid pixels and settings recovery.
- On an attended rig with the [ASCOM simulators](https://ascom-standards.org/help/html/905bf41a-9a13-47c1-a9dd-4a354a8c4432.htm)
  installed, run `cargo test -p capture-driver-ascom --lib installed_camera_simulator -- --ignored --nocapture`.
  Both host sizes captured 800 × 600 pixels and aborted a 30 s exposure.
  These were two clients of the same installed simulator.
- With the Switch simulator installed, use
  `cargo test -p capture-driver-ascom --lib installed_power_simulator -- --ignored --nocapture`.
  The 32-bit and 64-bit hosts both read the factory simulator, switched
  its Generic Power switch on, verified it and restored it to off.
  See [Power](power.md) for operator controls and limits.
- With the CoverCalibrator simulator installed, use
  `cargo test -p capture-driver-ascom --lib installed_panel_simulator -- --ignored --nocapture`.
  Both bitnesses reported a 0–100 range, verified level 33, stopped
  the lamp, opened the cover and restored the closed position.
- With a current console and debug daemon build, set
  `$env:PSF_TEST_ASCOM='1'` in PowerShell and run
  `npm run test:browser -- ascom.spec.ts` in `console`. Chromium and
  WebKit each connected, previewed, saved and reopened a light at phone
  and desktop sizes.
- The Remote comparison describes deployment and ownership. The
  [network measurements](imagebytes.md) use Alpaca test devices. No
  Remote Server installation or physical equipment was changed.
  Record attended results in [#32](https://github.com/theatrus/psf-capture/issues/32).
