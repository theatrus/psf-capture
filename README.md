# PSF Capture

A headless daemon that runs a telescope rig, with a control panel that can
be remote. It is the capture companion to PSF Guard. The design record and
delivery plan are in [docs/design/psf-capture.md](docs/design/psf-capture.md).

This is Phase 0: the workspace, a daemon with its journal, event stream,
API and a bare console, simulated devices, and regain's cameras, EAF and
EFW.

```sh
cargo run -p psf-capture -- run --simulate
# open http://127.0.0.1:7340/ for the console, or:
curl http://127.0.0.1:7340/api/v1/devices
curl -X POST -H 'content-type: application/json' \
  -d '{"command":"move_focuser","position":24900}' \
  http://127.0.0.1:7340/api/v1/devices/focuser/commands
curl -N http://127.0.0.1:7340/api/v1/events
curl http://127.0.0.1:7340/api/v1/journal?limit=20
```

With `--simulate` the rig has:

- a mount: regain's iOptron driver against its wire-level simulator,
  behind regain's position guard;
- a guide camera: frames from tomoshibi's synthetic sky, measured with
  tomoshibi's port of PHD2's star finder;
- a main camera, whose stars blur as the focuser leaves best focus;
- a focuser whose drive has 40 steps of slack, with backlash compensation
  set to approach outward with a 100-step overshoot;
- a filter wheel with L, R, G, B, Ha, OIII and SII.

regain's own devices run through `regain-device`, a worker that
`cargo build` puts beside `psf-capture`. Build the workspace first:

```sh
cargo build --workspace
# regain's simulated ZWO camera, EAF and EFW, through the real worker:
./target/debug/psf-capture run --regain-simulate --focus-overshoot 100
# or real ones, by model and serial:
./target/debug/psf-capture run --regain-camera "ZWO ASI2600MM Pro" \
  --regain-focuser --regain-wheel --filters L,R,G,B,Ha,OIII,SII
```

With `--simulate` as well, regain's devices are listed as
`regain-main-camera`, `regain-focuser` and `regain-filter-wheel`.

The journal is a SQLite database in `--data-dir`, by default a
`psf-capture` folder in the user's local application data. Every command
is written to it before it is sent. The event stream is Server-Sent
Events: a snapshot, then each change; a client that reconnects is sent
what it missed. The daemon has no accounts yet, so it serves loopback
only.

| Crate | Holds |
|---|---|
| `capture-types` | Devices, their state, commands, the journal's records, events and health, shared with the console. TypeScript declarations behind the `ts` feature. |
| `capture-device` | The driver trait, the five results of a device call, the owner thread that alone commands each device, focuser backlash compensation, and the rig's event bus. |
| `capture-store` | The journal. |
| `capture-driver-regain` | regain's native drivers as devices: mounts, cameras through `regain-core`'s camera session, the ZWO EAF and EFW; and the `regain-device` worker they start. |
| `capture-driver-sim` | Simulated devices. |
| `capture-server` | The Axum API under `/api/v1`, in PSF Guard's response envelope; the event stream; the console. |
| `psf-capture` | The executable. |

regain and tomoshibi are pinned by git revision in the workspace
`Cargo.toml`. The toolchain is PSF Guard's, from `rust-toolchain.toml`.
