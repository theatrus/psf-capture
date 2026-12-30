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

## Follow dome

Use this only with an integrated controller that already follows the
correct telescope. Verify the telescope link, geometry and limits at
the controller first. Capture requests [ASCOM dome following](https://ascom-standards.org/newdocs/dome.html)
through Alpaca. The controller chooses the azimuth. Capture cannot confirm
that the slit is clear or that the controller is paired to the right mount.

1. Under **Safety → Settings**, select **Allow dome following** for the
   dome. Leave it off for a roll-off roof. Opening and closing have
   separate permissions.
2. Connect one mount and a safety monitor. Verify the shutter is open,
   weather is safe and both mount and dome are stationary. Pause work,
   stop guiding and release reservations.
3. On the rig console choose **Follow dome**. Check the names and
   clearance. Choose **Confirm follow** within 20 seconds. Wait for
   **Following** before resuming work. Stay with the equipment.
4. To finish, pause work and choose **End follow**. Wait for **Follow off**
   and check motion has stopped before changing connections.

**Unsupported** means the device reported `CanSlave=false`. **External
follow** means the controller was following before this request. Use the
controller to end that session. Capture never takes it over. No reading,
a drill or an override blocks starting. Only a local configure user can
confirm. Confirmation expires on changed evidence or a stop.

Capture checks weather, shutter, mount and controller again before asking
for `Slaved=true` once. It reads back `Slaved` and `Slewing`. **Stop**,
unsafe conditions, lost telemetry or an interrupted session end Capture's
request. It asks once to turn off following if needed and checks that both
flags are false. It never uses `AbortSlew` for following. Shutter protection
operates independently.

### After an interruption

- Treat **Stop unconfirmed** as possible motion. Use the independent stop
  if necessary. Check the controller and disable following there.
- A restart leaves the controller alone. Reconnect the original controller
  under the same name and address, device number and simulator setting.
  After checking the hardware, choose **Verify stop**. This takes a fresh
  reading before clearing the hold.
- If **Run** shows [recovery](recovery.md), choose **Review → Recheck**.
  Check both sets of readings before **Use current**. Start following
  explicitly when ready. Neither a retry nor a restored plan enables it.
