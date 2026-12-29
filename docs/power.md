# Power

Use a spare auxiliary output such as a fan. Keep the mount, roof,
camera, safety equipment and control computer on independent supplies.
Capture has no way to determine what a cable powers.

## Set outputs

1. Enable **Setup → Power**. Try **Simulated** first. Hardware supports
   a Windows ASCOM driver or an Alpaca host and switch number.
2. Choose **Save & connect**. Inspect the name, channels, values and
   ranges on **Devices**. Every channel starts read-only.
3. Choose **Set outputs**. Check the number and name against the wiring
   before selecting **Allow**. Choose **Save & connect** again.
4. Remove approvals before changing wiring or replacing the box. An
   identical replacement can report the same names. Check saved setups
   too. Each one keeps its own approvals.

## Switch between lights

Choose **Pause** and wait for **Paused**. End any guide session or
preview loop. Open **Manual → Equipment** or **Devices**. Check the
current state, choose **Turn on** or **Turn off** and confirm the named
output within 15 seconds. Verify the load before choosing **Resume**.

Only the rig console can switch an output. A viewer or a Guard Live
session can inspect readings. API tokens, MCP, routines and automatic
shutdown cannot switch power. An operator change goes in the journal
with the channel, requested state, actor and result.

**Stop** cancels a pending check. It leaves outlet states alone. Once a
write has gone out, Capture checks the reply and readback. If the reply
is lost or the value differs, inspect the load directly before deciding
what to do. Capture never retries the write on its own. A driver reading
does not prove that the physical relay or load responded.

## Driver checks

The [ASCOM Switch interface](https://ascom-standards.org/newdocs/switch.html)
can mix sensors, variable outputs and binary channels. Capture reads
V2 and V3 devices with up to 128 channels. Only writable outputs where
one step spans the range qualify, following the
[ASCOM switch FAQ](https://ascom-standards.org/newdocs/switch-faq.html).
The display uses driver units. Where the driver provides no unit, use
the manufacturer's limits.

Before sending a single synchronous `SetSwitch`, Capture rereads the
box identity, channel count, selected channel name, write permission,
limits, step and current state. An active asynchronous move, stale
confirmation or a preflight longer than ten seconds prevents the write.
A fresh reading must agree with the requested state. A busy rig, active
automatic work or a safety response blocks switching. Protective actions
can preempt the check.

## Evidence

- `cargo test -p capture-driver-alpaca --test power` uses local HTTP,
  including a failed sensor, a remapped channel, changed permissions,
  a busy channel, lost replies, timeouts and incorrect readback.
- `cargo test -p capture-device power_tests` checks operator attribution,
  exclusivity, cancellation and a dropped request.
- [ASCOM host checks](ascom.md) exercise the Windows simulator. Test
  physical wiring separately under [#32](https://github.com/theatrus/psf-capture/issues/32).
