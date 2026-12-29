# Alpaca camera transfer

The camera driver handles the [ASCOM camera interface](https://ascom-standards.org/newdocs/camera.html).
The network bridge follows the [Alpaca API, section 8](https://ascom-standards.org/AlpacaDeveloper/ASCOMAlpacaAPIReference.html).
Only two-dimensional integer ImageBytes frames can enter the capture path.
Select a raw mode on a color camera. The bridge rejects JSON images, RGB
planes, fractional samples and values outside the unsigned 16-bit range.

The bridge reads short strips of columns directly into row-major shared
storage. A missing acknowledgement never triggers a second exposure.
An unsupported gain, offset or abort is omitted from the controls.
The driver keeps the current readout mode. A change of mode outside
Capture requires reconnecting the device. Gain and offset overrides apply
to one exposure. A camera can reject cooling targets within the displayed
range.

All camera backends hand the same raw frame to Capture. Seiza FITS writes
the file and reads it for History and autofocus replay. Seiza also handles
Bayer reconstruction, stretching, star measurement and plate solving.
The camera test opens both the cropped and full saved frames with
`seiza-image-io`, checks the headers and compares every ADU. The UI's
in-memory JPEG and PNG encoders operate on the display pixels only.

## Simulator checks

The Windows daemon connected to the official [ASCOM Alpaca Simulators
v0.4.0](https://github.com/ASCOMInitiative/ASCOM.Alpaca.Simulators/releases/tag/v0.4.0)
running on Linux x64 under WSL. A directed search found camera, wheel,
focuser and rotator. The test saved an 800 × 600 light, aborted a 30 s
light, changed the filter, moved the focuser 20 steps, then saved a
320 × 240 region at 2× binning. Both FITS files reopened through History
with the expected filter. There was no file for the aborted light.
The rotator has separate loopback tests.

The [60 MP benchmark jobs](https://github.com/theatrus/psf-capture/actions/runs/52459310781)
reported these single runs at `8469892`. All four platform jobs passed.
The separate documentation job flagged a bare link, corrected afterward.

| Client | Elapsed | Peak MiB |
|---|---:|---:|
| Windows x64 | 568 ms | 122.25 |
| macOS arm64 | 317 ms | 123.78 |
| Linux x64 | 1,213 ms | 121.41 |
| Linux arm64 | 1,099 ms | 120.06 |

## Measure a transfer

Run at the repository root with Python 3.9 or later.

```sh
cargo test --locked -p capture-driver-alpaca
cargo build --locked --release -p capture-driver-alpaca --example transfer
python3 tools/check_imagebytes.py
```

On Windows use `python` for the last command. The script starts a
temporary loopback server. The release client requests a 10,000 × 6,000
frame. The server immediately makes the 16-bit image available. Timing
covers a complete camera command, including state checks, the readiness
poll and network decoding. The client then checks all 60 million pixels.
Peak resident memory covers the whole client process. The server, FITS
writer and analysis workers run outside this measurement.

Each Rust CI job prints its result under **Measure 60 MP Alpaca transfer**.
This is a repeatable loopback test. A real camera also spends time exposing,
reading the sensor and transferring data across its own link.
