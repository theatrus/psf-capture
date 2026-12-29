# Compare guiding

Run the same rig and target in alternating blocks with Capture and PHD2.
Use one guider at a time. Keep exposure, image scale, filter and cadence
fixed. Copy the original logs after each block. Capture writes to
`guiding/logs` in its data folder.

```sh
psf-capture replay-guide capture.txt phd2.txt
psf-capture replay-guide --strict --tolerance 0.0015 reference.txt
```

The command reads local logs up to 64 MiB each and prints JSON in input
order. It needs no daemon or hardware. Each **Guiding Begins** section
is a separate session. A calibration is counted separately. A CSV with
a PHD2 column header has no settings or scale.

## Read the report

- **Samples** counts steady mount measurements. Elapsed time is the last
  logged offset in seconds. Inspect exclusions for dropped stars, error
  rows, pauses, settling, adaptive optics and unreadable rows.
- **RMS** uses the root mean square of the raw RA and Dec errors, with
  the axes combined in quadrature. The report covers the entire block.
  Live guiding uses recent samples. Compare `rms_arcsec` only when the
  log has a known image scale. The PHD2 writer treats exactly 1.0 as
  unspecified. Keep the measured scale with the observing notes.
- **Corrections** replays Tomoshibi with the recorded settings and
  compares its output with the logged correction in pixels. Direct
  dither moves and deduced moves after a drop are counted separately.
  The report includes each axis's largest absolute difference and its
  first 20 mismatches. The default tolerance allows for rounding.
- **Unavailable** means the header lacks settings or the algorithm
  cannot be replayed. Predictive PEC logs omit required state. Other
  axes and the measured guiding errors can still be compared.
- **Strict** exits unsuccessfully for differences, unverified axes,
  incomplete sessions, unreadable rows or no steady samples. Without
  this option a valid report can include differences.

A matching replay checks the controller output. It cannot establish
backlash, actual pulse delivery or star quality in science frames.
For a field comparison, choose the acceptable RMS difference from the
rig's own PHD2 history before observing. Compare star shapes in Guard
and report exclusions, exposure, calibration changes and weather with
each block.

## Compare blocks

Choose a margin from the rig’s earlier PHD2 results and a minimum steady
sample count per block before observing. Keep the same clock, rig, guide
scope, target, filter and cadence throughout. Stop one guider and release
its equipment before starting the other. Record at least two pairs.
Either guider can go first.

Save the full logs beside a schedule such as `trial.json`. Each session
number counts **Guiding Begins** sections from 1 within that file. This
example uses two PHD2 sessions and two separate Capture logs. The numbers
are examples only.

```json
{
  "rig": "East",
  "target": "M 42",
  "margin_arcsec": 0.15,
  "min_samples": 120,
  "blocks": [
    { "log": "phd2.txt", "session": 1 },
    { "log": "capture-a.txt", "session": 1 },
    { "log": "phd2.txt", "session": 2 },
    { "log": "capture-b.txt", "session": 1 }
  ]
}
```

```sh
psf-capture compare-guide trial.json --strict
```

- **Inputs** must alternate in local time with no overlap. Use 2 to 64
  pairs, full logs with the writer’s version line, the same recorded
  image scale and a fixed exposure in milliseconds. Avoid clock changes.
  Rig and target come from the schedule. Confirm both in the observing
  notes. Logs alone cannot verify them.
- **Blocks** show the original file’s SHA-256, session times, steady
  sample count, exclusions and both axes of RMS. Inspect lost stars and
  gaps even when a block reaches the minimum.
- **Difference** is Capture total RMS minus PHD2 total RMS in arcseconds
  for each adjacent pair. Negative means lower RMS in Capture. The mean
  gives each pair equal weight. `within_margin` is true when that mean is
  at or below the selected margin.
- **Incomplete** blocks have a missing end, too few steady samples,
  unreadable rows or adaptive optics steps. Affected differences, the
  overall mean and the margin result stay null. `--strict` exits
  unsuccessfully for incomplete data or an exceeded margin. Invalid
  schedules always fail.

This is a comparison of the selected sessions. Inspect individual
differences, weather and the corresponding science-frame shapes in PSF
Guard before drawing conclusions about a rig.

## Reference checks

The [pinned Tomoshibi tests](https://github.com/theatrus/tomoshibi/blob/0c361f0cf285d3939f00d429ce4ad242ffc57b46/crates/tomoshibi/tests/replay_phd2_logs.rs)
include recorded PHD2 logs under `crates/tomoshibi/tests/data/phd2`.
With the default tolerance, `performance_dataset07.txt` matches all
372 corrections per axis. In `performance_dataset03.txt`, check RA frames
359 and 360 and Dec frame 58. Rounded inputs near the minimum move
explain these three differences. Run `cargo test -p capture-guide` for
simulated calibration, saved logs, correction errors and missing data.

## Record guide stars

Use the recorder on the same computer as PHD2. Start guiding in PHD2
and enable its event server. Choose a new folder for each recording.

```sh
psf-capture record-guide stars --frames 30 --timeout 300 --port 4400
psf-capture replay-stars stars --tolerance 0.25 --strict
```

The recorder listens on a client connection to the local
[PHD2 event server](https://github.com/OpenPHDGuiding/phd2/wiki/EventMonitoring).
It issues no equipment commands. A guide step triggers `get_star_image`.
The reply must have the same frame number. The default is a crop of
up to 63 × 63 pixels, including the primary star. Capture writes each
verified frame with Seiza as unsigned 16-bit FITS.

- **Limits** are 1 to 1,000 guide steps and 1 to 3,600 seconds. Timeout
  covers the connection and event stream. Allow time for disk writes.
- **Missed** steps retain the event and the reason. A partial run exits
  unsuccessfully. Replay reads every committed pair, even after a stop.
- **Privacy**. The original event in each `step-NNNN.json` can include
  host, mount and time. Review it before sharing.
- **Results** compare Tomoshibi's measured centroid with PHD2's position.
  Strict mode requires a match for every requested step. Each record
  includes mass, SNR and HFD differences when those measurements exist.
  They do not change the position tolerance.

### Full frames

For lock-relative displacement, pass `--full-dir` with the absolute
path to the folder PHD2 uses for `save_image`. This is optional.
Use a local disk with room for two copies. Start with a short test.

```sh
psf-capture record-guide fields --frames 3 --full-dir "/path/to/phd-images"
psf-capture replay-stars fields
```

PHD2 creates a temporary file for each save. Capture reads only new
images in the selected directory. It leaves PHD2's files there and
writes its own verified copy in the new recording folder. Review disk
use after recording. Full-frame requests stop if the space check cannot
reserve 2 GB plus room for the incoming images.

The complete crop must occur exactly once in the saved pixels. A mismatch
means the recording cannot pair the event and image. Capture preserves
the lock coordinates when PHD2 supplies them. A multi-star guide offset
can differ from the primary star's displacement. Inspect both values.

`cargo test -p capture-guide --test recording` uses a local protocol
fixture with generated stars. It covers interleaved events, changed
images, bad paths, partial replies and interrupted runs. It does not
establish accuracy on real guide-camera frames.
