# INDI

1. Start the drivers on the rig's INDI server. Use a trusted network.
2. In **Setup**, choose **Hardware**. Enable a device and select **INDI**.
3. Enter its server address, for example `scope.local:7624`. Select **Find**
   or enter the exact device name. Repeat for each device.
4. **Save & connect**. Check the reported values, then try **Test frame**
   in **Run**. Use **Frame history** for saved lights.

**Find** only reads device descriptions. Each selected device gets a TCP
connection on its own owner thread. Closing it leaves the server and
shared hardware connections in place. Use one controller per device.
INDI broadcasts property changes to subscribers. Simultaneous camera
clients can make it impossible to identify which exposure produced a file.

## Controls

| Device | Requirements and limits |
| --- | --- |
| Camera | Main or guide, using the driver's primary sensor (`CCD1`). Use **FITS** and **Client** or **Both**. Select distinct camera devices. |
| Exposure | Light, focus and guide use light frames. Dark, flat and bias need the matching frame type. Abort requires `CCD_ABORT_EXPOSURE`. |
| Readout | Square bins, crops in delivered pixels, integer gain and offset when exposed by standard properties. Check the returned dimensions. |
| Cooling | Requires a temperature target and an on/off switch. A reconnect clears the local target. Verify it before resuming. |
| Mount | Epoch-of-date coordinates, tracking, slew, abort, park, unpark and guide pulses where supported. See [mount controls](mount-drivers.md). |
| Focuser | Absolute steps. Configure backlash once. Abort needs `FOCUS_ABORT_MOTION`. |
| Wheel | The first INDI slot maps to slot zero in the API. Keep the driver's filter names or enter one unique name per slot. |

The [INDI protocol](https://docs.indilib.org/protocol/) carries
[standard properties](https://docs.indilib.org/drivers/standard-properties/)
and [image data](https://docs.indilib.org/drivers/basics/binary-transfers.html).
The bridge accepts plain and zlib-compressed FITS up to 512 MiB. Seiza
reads the image and Bayer metadata. PSF Capture keeps a single unsigned
8- or 16-bit plane at its original ADU values and writes the captured
frame with the usual Seiza FITS writer. RGB, floating point and non-FITS
transfers are unsupported.

## Recovery

If a command loses its reply, check the device position and the saved
frame count. The owner reconnects and reads status. It never resends
the pending motion or exposure on reconnect. Resolve driver alerts
at the server, then resume from **Run**.

## Verification

- `cargo test --locked -p capture-driver-indi` checks chunked and compressed
  images, geometry, row order, CFA offsets, errors and connection loss.
- `console/e2e/indi.spec.ts` takes a simulated light, sends the saved
  FITS back through a loopback INDI driver, then checks Run and History.
- CI uses [Ubuntu's INDI simulators](https://packages.ubuntu.com/noble/arm64/indi-bin/filelist)
  inside a private Linux network namespace. See `tools/check_indi.py`.
  For an existing **simulator-only** server on loopback with the CCD,
  focuser, wheel and telescope simulators, connect the telescope first
  and set `INDI_SIMULATOR_PORT` to the port. Run
  `cargo test --locked -p capture-driver-indi --test simulators -- --ignored --nocapture`.
  The test slews, guides, stops, parks and unparks the simulated mount. It also moves the focuser and wheel and changes cooling.

The Windows client also ran against an isolated Linux INDI 1.7.5 server.
It saved a 1280 × 1024 light, aborted a 30 s exposure, moved the focuser
and wheel and saved a 320 × 240 crop at bin 2. History served both
previews. The driver test verified the next full frame and compared
all saved pixels through Seiza. Physical device checks are tracked in
[issue #32](https://github.com/theatrus/psf-capture/issues/32).
