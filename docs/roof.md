# Attended roof opening

Use **Safety** from the rig console with configure access. This is a
person's decision at the equipment. Capture can check telemetry but cannot
see an obstruction, confirm who is physically present or replace a hardwired
emergency stop. Keep automatic protection independent of the daemon.
Verification to date uses a loopback simulator. Track installation tests
in [#32](https://github.com/theatrus/psf-capture/issues/32).

## Before enabling

- Verify the moving envelope, clearance, limit switches, independent
  weather protection and physical stop with the equipment owner.
- Connect a safety monitor and a roof through Alpaca. Check the device
  number and connection. The dome must report shutter state and motion
  and support shutter control.
- Under **Safety → Settings**, choose **Allow roof closure** and, for
  this roof only, **Allow opening**. Choose the weather response appropriate
  to the installation. **Hold** stops opening. **Stop, park & close roof**
  also requests a protective close while the condition calls for one.
- Use **Simulated roof only** exclusively with a simulator. It accepts
  simulated mount telemetry, which cannot verify physical clearance.

## Open once

1. Pause or end work. Stop guiding and release reserved devices.
2. Park every mount. Even a roof configured to clear the telescope in
   any position requires park for an opening.
3. Choose **Open roof**. Verify the name, closed shutter, weather monitor
   and parked mounts. Look at the path and the sky.
4. Choose **Confirm open** within 20 seconds. **Cancel** leaves the roof
   alone. Stay with the roof until it stops.
5. Check the shutter, safety verdict and any plan's resume time. A
   previously weather-held plan can continue after its safety delay.
   An operator-paused run stays paused.

An override, a drill, stale evidence or an active safety response blocks
opening. Any safety edit cancels the pending confirmation. A different
operator, a repeated submission or a daemon restart cannot reuse it.
The console is the only client that can confirm. Live, API tokens, MCP,
night schedules and recovery never issue an Open.

## During motion

The supervisor checks park over time, queries each safety monitor again
and verifies that the roof is closed and stationary. Other work is refused during opening. The rig retains control when the
tab closes.

Capture sends one `OpenShutter` and reads `ShutterStatus`. Open is the
only successful result. The normal limits are 30 seconds to begin and
five minutes to open. A missing acknowledgement never triggers another
Open. See the [ASCOM dome interface](https://ascom-standards.org/newdocs/dome.html)
for readback and `AbortSlew` semantics.

**Stop** interrupts the request. So do lost weather evidence, lost park,
an equipment safety action or a normal daemon shutdown. The supervisor
attempts to halt opening, leaves a known protective close alone, and
reports the observed shutter state. A separate weather response can still
demand a close. A network interruption or late command can leave movement
unconfirmed. Use the independent stop if needed. Check the hardware and
**Journal** before trying again.
