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

## Reference checks

The [pinned Tomoshibi tests](https://github.com/theatrus/tomoshibi/blob/0c361f0cf285d3939f00d429ce4ad242ffc57b46/crates/tomoshibi/tests/replay_phd2_logs.rs)
include recorded PHD2 logs under `crates/tomoshibi/tests/data/phd2`.
With the default tolerance, `performance_dataset07.txt` matches all
372 corrections per axis. In `performance_dataset03.txt`, check RA frames
359 and 360 and Dec frame 58. Rounded inputs near the minimum move
explain these three differences. Run `cargo test -p capture-guide` for
simulated calibration, saved logs, correction errors and missing data.
