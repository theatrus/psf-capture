# Live stacking

1. Start a sequence or a Guard plan. Wait for a saved light.
2. Tap **Stack** under the image. Watch the aligned light count, exposure
   total and filter. Skipped lights add no time.
3. Use **Pause**, **Step** and **Resume** as usual. Focus and test frames
   take over the viewer. The next saved light brings the stack back.
4. Tap **Single** for color, star measurements, field sharpness or native
   pixels. **History** can also stack up to a selected light.

The preview is a monochrome, uncalibrated mean. Frame details describe
the current exposure. The stack adds no files and changes no exposure
counts, grades or Guard decisions. Previewing a light does not wait for
a Guard grade. A skipped light can still count toward the run.

## What goes in

Capture looks back through 128 saved frames on that camera. It groups
lights by run, Guard goal if present, target name, backend, filter, exposure,
dimensions, Bayer pattern and readout. Older receipts without a run or
goal, individual manual shots and calibration frames have no **Stack**.
After a manual slew, start a new run if the target has changed.

Each new input passes the saved-file checks before Seiza registers it.
Missing or changed files, mount movement, guide loss and registration
failures add to the skipped count. If the newest light was skipped, the
preview still shows the earlier integration. Restore missing originals
and use **Check file** to verify them. **Retry** tries an unsuccessful
request again without taking another exposure. On a timeout, **Showing #**
identifies the last successful preview in the same group. Jumping to an
earlier frame hides any later stack. A light already considered stays in the count until a
rebuild.

## Limits

One stack runs on demand per daemon, outside the exposure loop. It starts
from at most eight matching lights and adds new ones in capture order.
A different group, jumping back, missing more than eight matching lights
between updates, daemon restart, ten idle minutes or exceeding 512 inputs
rebuilds from recent files. Another client can change the active group.
Reopening the same stack does not add a light twice.

The stack worker bins to at most 1280 pixels on the long side, using whole
color cells for Bayer data. Seiza handles image I/O, alignment, stacking
and display stretch. The low-priority worker gets 20 seconds for the first
reference and 10 for later lights, plus one second per megapixel. On a
timeout Capture stops the worker. The next request rebuilds from disk.
Original FITS and XISF files retain their resolution.

`GET /api/v1/captures/{id}/stack` returns the preview and counts for a
saved light. MCP exposes the same view with `get_stack`. Use the saved
exposure ID shown in History.
