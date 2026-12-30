# Bench log

Record each camera and driver combination separately in
[#32](https://github.com/theatrus/psf-capture/issues/32).
All physical combinations and acceptance nights below remain untested.

## Save evidence

1. Open **Run → History**. Select a saved exposure. Choose **Check file**.
   Keep the saved ID and the result. Use **Live** to return to the run.
2. On the daemon host, replace the example IDs with those from History.

   ```sh
   psf-capture bench 412 427 --json > bench.json
   ```

   Use `--camera main --last 3` instead of IDs to check up to three
   recent files. The limit is 30. Use a View token on signed-in rigs.
3. Keep the original files privately. Before sharing the JSON, review
   camera IDs, Guard IDs and hashes. The report excludes paths, addresses,
   tokens, target names, driver messages and image pixels.

The command reads the rig snapshot once. Each check rereads one file
from disk, compares byte count and SHA-256, then decodes it with Seiza.
It checks size, frame type, exposure, start time and identifiers against
available journal data. Older entries may have only the file receipt.
`backend` on a check comes from the original save or is null on older
entries. `rig.devices` reflects today's setup. External simulators use the
same backend as hardware. Always record which one was used.

A successful check confirms the saved file. Record exposure quality,
safety and run counts separately. A failed check leaves the file alone.
The bytes and hash in the report always describe the original receipt.

| History | Action |
| --- | --- |
| Verified | Keep the saved ID. Choose **Verified** to check again. |
| File missing | Check the folder and storage mount. |
| File changed | Keep the current copy separate. Compare with the original. |
| Invalid file | Check the format and pixel data against the original. |
| Wrong frame | Match the saved ID, camera and exposure with the journal. |
| Unavailable | Check storage access. |
| Check failed | Check the connection and View access. |

Use `GET /api/v1/captures/{id}/check` or MCP `check_capture` to check a
single receipt. The result is `verified` or `failed` with a reason.
The CLI exits nonzero on any failed check, no matches or a request error.
Check the exit code even when JSON was written.

## Record a run

- **When** — UTC interval, Capture version and commit, OS and architecture
- **Source** — built-in simulator, external simulator, bench or sky
- **Camera** — model, firmware, backend, driver and SDK versions
- **Rig** — mount, wheel, focuser, guide camera, firmware and drivers
- **Console** — laptop and phone model, OS, browser and version
- **Evidence** — saved IDs, hashes, requested and delivered settings
- **Results** — pass, fail or untested for each step, observed counts,
  first failure and recovery

Use a simulator first. Only test physical motion on an attended rig with
known limits and a working stop. Skip unsafe steps. Keep failed captures.

- [ ] Take a **Test frame**. Check dimensions, orientation and preview.
- [ ] Start a short saved run. Check **Now**, **Next** and progress.
- [ ] **Pause**. Wait for the current frame to finish. Adjust focus or
  filter. Check readback before **Resume**.
- [ ] Queue **Focus next** during a light. Confirm one autofocus before the
  following light. Match light IDs and counts across the pause.
- [ ] Check **History** and **Live** from both screens.
- [ ] Abort a test exposure. Check that no incomplete frame counts.
- [ ] With motion stopped, check disconnect and reconnect. Record what
  blocked new work, what resumed and what required confirmation.
- [ ] Restart Capture. Check the same IDs and hashes again.
- [ ] For Guard, record server version, plan and accepted FITS IDs.
  Compare grades and goal counts before and after a reconnect. Check
  for duplicates. Keep rejected and replacement IDs distinct.

## Restart

Use an attended rig with clearance, an independent stop and no scheduled
work. Disable automatic plan resume. Record process loss and host reboot
as separate trials. Start with the simulator. Avoid an abrupt power cut
to a live rig.

- [ ] Save one frame, then interrupt the daemon during the next exposure.
      Record UTC time, last receipt, gain, cooling target, tracking and park.
- [ ] Read `psf-capture recovery --data-dir PATH --json` before restarting.
      Confirm that inspection leaves the original record intact.
- [ ] Start the same rig. Compare **Last seen**, **Previous** and **Checked**
      with an independent observation. Check the camera, mount, focus, filter,
      rotator, lamp, power outputs, roof and safety inputs present.
- [ ] With a changed gain, confirm that review holds new work. Restart again
      during review. Check the original evidence, then correct and recheck.
- [ ] Verify the mount reference and clearance. Resume manually. Check that
      the first receipt counts once and the next frame has a separate file.
- [ ] Run `psf-capture service check --data-dir PATH`. Confirm **Journal
      matched**, the expected boot or sign-in trigger and the last timestamp.
- [ ] Repeat with a controlled computer restart. Record whether the service
      returned on its own, which devices kept power and any manual actions.

Keep the private [recovery record](recovery.md) local. Share the backend,
times, checks and redacted bench report with issue #32.

## Cover and lamp

- [ ] Follow the [panel checks](flat-panel.md#attended-checks). Record
  the cover indication at each limit and after an interrupted move.
- [ ] Compare requested brightness with the hardware indication. Confirm
  zero before reopening, after Stop and after reconnect.
- [ ] Pause a light run, take a flat, restore the optical path and resume.
  Match the saved lights and flat against the journal.

## Backend checks

### Regain

- [ ] Record the native driver, transport, SDK, firmware and any simulator
  flag. Check the selected camera before starting a run.
- [ ] Compare gain, offset, bin, region and cooler readback where supported.
- [ ] Check abort, worker recovery and the first frame after reconnect.

### ASCOM COM

- [ ] Record Platform, ProgID, driver version and 32- or 64-bit helper.
- [ ] Check full frame, cropped frame, orientation and pixel range.
- [ ] Check abort and reconnect through each supported helper.

See the [Windows simulator checks](ascom.md).

### Alpaca

- [ ] Record server, driver and device versions, local or remote link,
  ImageBytes or JSON, and advertised pixel type.
- [ ] Check a full frame and a supported crop. Record readout time.
- [ ] Check abort and idle link recovery without repeating a command.

See the [Alpaca simulator and transfer results](imagebytes.md).

### INDI

- [ ] Record server and driver versions, link and CCD selection.
- [ ] Check binning, subframe coordinates and the delivered FITS image.
- [ ] Check BLOB delivery, abort and reconnect. Exclude stale exposures.

See the [INDI simulator checks](indi.md).
