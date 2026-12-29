# Guide darks

1. Pause the run or plan. End Loop and stop guiding.
2. In **Setup → Guiding**, choose the guide camera. Set **Seconds**
   to the guiding exposure. Let the temperature settle.
3. Cover the camera. For an off-axis guider, cover the telescope.
   Open **Guide darks**, choose 2–64 frames and check **Camera covered**.
4. Select **Build dark**. You can reload the page or **Cancel darks**.
   Stop also ends the stack. An unfinished stack never replaces a master.
5. **Uncover the camera** when the stack ends, including after a failure.
   Check the frame size, exposure, background and hot and cold pixel counts.
6. Choose a correction. Start guiding. The guide report identifies
   the master used. A mismatch leaves the frame raw and shows the reason.

| Correction | Effect on the next matching guide session |
| --- | --- |
| Off | Leave the guide frames raw. New masters start here. |
| Dark | Subtract the master with Tomoshibi's median pedestal. |
| Defects | Repair hot and cold pixels from the master's defect map. |

The guider uses a copy. Science images, Loop, the raw star profile and the
frames saved as evidence of a loss keep their original pixel values.
Guide darks never advance a sequence or go to Guard. Select **Remove**,
then **Delete** to discard an entry.

## Matching

Use 0.001–60 s, rounded to milliseconds. The selected camera, driver,
reported model, pixel size, Bayer pattern, exposure, frame dimensions,
gain, offset, binning, readout mode and region must match when reported.
The sensor temperature may differ by at most 3 °C. If only one frame
has a temperature, it cannot match. The guider checks again on each frame.

The local camera setup, including a selected serial number or endpoint,
contributes to the match. The index stores a digest. Two identical cameras
using the same connection with no reported identity can look alike.
Rebuild the master when changing cameras or moving a cable between them.

## Storage and checks

Capture averages each sensor pixel in a 32-bit accumulator and saves a
16-bit master through Seiza FITS. The stack accepts up to 32 megapixels
(33,554,432 pixels) per exposure. Tomoshibi derives the map from the
master. The library and its index are under `guiding/darks` in the data
folder. The daemon validates size, digest, dimensions, type, exposure,
stack count and identity before loading a file. A replaced file stays
untouched if you discard the entry.

**Preview** stretches the verified master. **Use** copies its exposure
to the guide form. Review the gain, offset, bin and temperature before
selecting a correction. Changing seconds resets **Camera covered**.

`GET /api/v1/guiding/darks` lists masters and current progress.
`GET /api/v1/guiding/darks/{id}/preview` returns a JPEG or a native PNG
crop with `x`, `y`, `width` and `height` in sensor image pixels.
`POST /api/v1/guiding/darks` accepts `build`, `cancel`, `select` or
`discard` as its `action`. A build also needs `camera`, `seconds`,
`frames` and `covered`. Other actions take the job or master `id`.
Select takes `mode` of `off`, `dark` or `defects`. MCP exposes
`guide_darks`, `get_guide_dark` and `edit_guide_darks` with the same access checks.

The automated checks use simulated cameras and synthetic defects.
A real bench check should repeat the steps above, restart the daemon,
verify the selected mode, then change exposure and check for a mismatch.
