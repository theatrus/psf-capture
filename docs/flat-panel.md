# Cover and flat panel

Use **Setup → Flat panel** with the main camera. Choose **Simulated** to
try a Regain OFP2 simulation without connecting equipment. For hardware
select one connection and **Save & connect**.

| Driver | Select |
| --- | --- |
| Deep Sky Dad OFP2 | USB serial. Regain opens a dedicated worker. |
| ASCOM | **Find**, then the installed Windows driver and bitness. |
| Alpaca | Host and port, then **Find** or enter the device number. |

Capture's ASCOM bridge and Alpaca client use the
[CoverCalibrator interface](https://ascom-standards.org/newdocs/covercalibrator.html).
A cover, a lamp or both may be present. **Devices** shows the reported
position, lamp state and brightness limit. Brightness uses the driver's
own scale. Zero means off.

## Take a flat between lights

1. Choose **Pause**. Wait for **Paused**. Finish any preview loop.
2. If moving a cover, verify clearance in person. Use **Mount → Park**
   first. Wait for park confirmation and tracking off.
3. Open **Run → Manual → Equipment**. Turn off the lamp before moving
   a cover. Choose **Close cover**, enter a low brightness and choose
   **Lamp on**. Check the reported level.
4. Select **Flat**, set seconds and take a **Test frame**. Check the
   histogram. Adjust exposure or use **Set level**. Check **Save** to
   keep a manual frame. It counts separately from the paused sequence.
5. Choose **Lamp off**. Wait for zero. Choose **Open cover** and verify
   the readback. Restore pointing and tracking as needed before **Resume**.

For a sequence, prepare the panel first and select **Flat → Panel** to
adjust exposure toward a target ADU. Use **Twilight** with the cover open
and lamp off. Without a configured panel, prepare the light source by hand.

## Set a level per filter

Choose **Flat → Panel**. Fill **Lamp** with a value in the displayed
range. **Add step** copies it for the next filter. Change the level,
filter and angle as needed. Leave **Lamp** blank to control it yourself.
Old sequences retain manual illumination.

Close the cover by hand or via the attended controls before starting.
Capture checks the level and reads it back before probing. The lamp
stays at that level through the step. Capture switches it off when the
step ends, on pause, on failure and during shutdown. A manual **Lamp off**
or an interrupted panel change requires a fresh **Resume**. If cleanup
fails, check the lamp locally. Capture never opens or closes a cover
automatically. No software cleanup can run after loss of host power.

**History → Lamp** and the `FLATLVL` keyword in FITS and XISF show the
level reported at the exposure, in driver units. The camera rejects a
frame if the panel reading changes or disagrees with the request.
Unconnected sources have no level. **Signal** and **Clipped** show
the measured flat result.

## Check the path

| Next exposure | Cover when present | Lamp when present |
| --- | --- | --- |
| Light, focus, solve or twilight flat | Open | Off |
| Dark or bias | Closed | Off |
| Panel flat | Closed | Ready, above zero |
| Fixed flat | Closed with a lit panel, or open to the sky | Ready or off to match |

The attached camera checks the panel before and after exposure. A missing
or stale reading, movement or an unexpected change blocks the frame.
Manual panel changes require idle or paused runs. **Lamp off** and
**Stop** can interrupt pending work. **Stop** includes the cover and lamp
alongside mount, camera, focuser, rotator and roof closure. If a cover
halts between limits, check the mechanism before commanding either end.
An unconfirmed stop names the device. Inspect it locally.

## Attended checks

For [#32](https://github.com/theatrus/psf-capture/issues/32), record
the panel model, firmware, transport and limits. Verify clearance with
the actual rig parked. Compare the closed and open indications with both
physical positions, verify a low level and zero, and record a flat and
a dark. Verify Stop, disconnect and reconnect under supervision. Confirm
light is blocked from the run until the path is clear. Keep a physical
means of turning off the lamp. Loss of power to the host or link can
prevent a software stop from reaching the panel.
