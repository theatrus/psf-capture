# PSF Capture

A headless daemon that runs a telescope rig, with a control panel that can
be remote. It is the capture companion to PSF Guard. The design record and
delivery plan are in [docs/design/psf-capture.md](docs/design/psf-capture.md).

This is the start of Phase 0: the workspace, a daemon serving its API, and
simulated devices.

```sh
cargo run -p psf-capture -- run --simulate
curl http://127.0.0.1:7340/api/v1/devices
curl -X POST -H 'content-type: application/json' \
  -d '{"command":"slew","ra_hours":6,"dec_degrees":60}' \
  http://127.0.0.1:7340/api/v1/devices/mount/commands
```

With `--simulate` the rig has a mount (regain's iOptron driver against its
wire-level simulator, behind regain's position guard) and a guide camera
(frames from tomoshibi's synthetic sky, measured with tomoshibi's port of
PHD2's star finder). The daemon has no accounts yet, so it serves loopback
only.

| Crate | Holds |
|---|---|
| `capture-types` | Devices, their state, commands and health, shared with the console. TypeScript declarations behind the `ts` feature. |
| `capture-device` | The driver trait, the five results of a device call, and the owner thread that alone commands each device. |
| `capture-driver-regain` | regain's native mount drivers as devices. |
| `capture-driver-sim` | Simulated devices. |
| `capture-server` | The Axum API under `/api/v1`, in PSF Guard's response envelope. |
| `psf-capture` | The executable. |

regain and tomoshibi are pinned by git revision in the workspace
`Cargo.toml`. The toolchain is PSF Guard's, from `rust-toolchain.toml`.
