import { useState } from 'react';
import type { CameraState, DeviceSummary, FilterWheelState, FocuserState, MountState, RotatorState } from '../api/types';
import { useCommand } from '../hooks/useCommand';
import { useMayOperate } from '../hooks/useRig';
import Power from './Power';
import PanelControls from './PanelControls';
import AbortControl from './AbortControl';
import CommandError from './CommandError';
import ExposeControl from './ExposeControl';
import HomeControls from './HomeControls';
import { homeBlocked, findingHome, mountFault } from '../home';

/** A field's number, or null while it holds none. */
const parse = (text: string) => (text.trim() === '' || Number.isNaN(Number(text)) ? null : Number(text));

function MountControls({ device, state, showSlew }: { device: DeviceSummary; state: MountState; showSlew: boolean }) {
  const { busy, failure, send, checking } = useCommand(device);
  const [ra, setRa] = useState('');
  const [dec, setDec] = useState('');
  const [raHours, decDegrees] = [parse(ra), parse(dec)];
  const controls = state.controls;
  const park = state.parked ? controls?.unpark !== false : controls?.park !== false;
  const track = controls?.track !== false;
  const needsTracking = controls?.track_before_slew && !state.tracking;
  const needsHome = homeBlocked(device);
  if (findingHome(device)) return <AbortControl device={device} />;
  if (device.position_check || mountFault(device)) return (
    <div className="controls">
      <HomeControls device={device} state={state} />
      <AbortControl device={device} />
    </div>
  );
  const canSlew = !checking && !needsHome && !busy && !state.slewing && !state.parked && !needsTracking &&
    raHours !== null && raHours >= 0 && raHours < 24 &&
    decDegrees !== null && decDegrees >= -90 && decDegrees <= 90;
  return (
    <div className="controls">
      {(park || track) && <div className="row">
        {park && <button
          type="button"
          disabled={busy || needsHome || state.slewing || (checking && state.parked)}
          onClick={() => void send(state.parked ? { command: 'unpark' } : { command: 'park' })}
        >
          {state.parked ? 'Unpark' : 'Park'}
        </button>}
        {track && <button
          type="button"
          disabled={busy || (checking && !state.tracking) || state.slewing || ((needsHome || state.parked) && !state.tracking)}
          onClick={() => void send({ command: 'tracking', enabled: !state.tracking })}
        >
          {state.tracking ? 'Stop tracking' : 'Track'}
        </button>}
      </div>}
      {showSlew && controls?.slew !== false && needsTracking && !state.parked && <span className="muted">Start tracking first</span>}
      {showSlew && controls?.slew !== false && (
        <form
          className="row"
          onSubmit={(event) => {
            event.preventDefault();
            if (canSlew) {
              void send({ command: 'slew', ra_hours: raHours, dec_degrees: decDegrees });
            }
          }}
        >
          <label>
            RA (h)
            <input type="number" inputMode="decimal" step="any" value={ra} onChange={(e) => setRa(e.target.value)} />
          </label>
          {/* No inputMode: a phone's decimal pad has no minus sign. */}
          <label>
            Dec (°)
            <input type="number" step="any" value={dec} onChange={(e) => setDec(e.target.value)} />
          </label>
          <button type="submit" disabled={!canSlew}>
            Slew
          </button>
        </form>
      )}
      <HomeControls device={device} state={state} />
      <AbortControl device={device} />
      <CommandError failure={failure} />
    </div>
  );
}

/** Gain, offset and the cooler, for a camera that has them. */
export function CameraSettings({ device, state }: { device: DeviceSummary; state: CameraState }) {
  const { busy, failure, send, checking } = useCommand(device);
  const [gain, setGain] = useState('');
  const [offset, setOffset] = useState('');
  const [target, setTarget] = useState('');
  const { cooler } = state;
  const settings = [
    { label: 'Gain', now: state.gain, text: gain, set: setGain },
    { label: 'Offset', now: state.offset, text: offset, set: setOffset },
  ].flatMap(({ now, ...rest }) => (now ? [{ now, ...rest }] : []));
  const fits = (value: number, min: number, max: number) => Number.isInteger(value) && value >= min && value <= max;
  const wrong = settings.some(({ now, text }) => {
    const value = parse(text);
    return value !== null && !fits(value, now.min, now.max);
  });
  const degrees = parse(target);
  if (!settings.length && !cooler) return null;
  return (
    <div className="controls camera-settings">
      {settings.length > 0 && (
        <form
          className="row"
          onSubmit={(event) => {
            event.preventDefault();
            void send({ command: 'set_camera', gain: parse(gain), offset: parse(offset) });
          }}
        >
          {settings.map(({ label, now, text, set }) => (
            <label key={label}>
              {label} ({now.min}–{now.max})
              <input
                type="number"
                inputMode="numeric"
                min={now.min}
                max={now.max}
                placeholder={String(now.value)}
                value={text}
                onChange={(event) => set(event.target.value)}
              />
            </label>
          ))}
          <button type="submit" disabled={checking || busy || wrong || (parse(gain) === null && parse(offset) === null)}>
            Set
          </button>
        </form>
      )}
      {cooler && (
        <form
          className="row"
          onSubmit={(event) => {
            event.preventDefault();
            if (degrees !== null) void send({ command: 'cool', target_c: degrees });
          }}
        >
          {/* No inputMode: a phone's number pad has no minus sign. */}
          <label>
            Target (°C)
            <input
              type="number"
              min={cooler.min_c}
              max={cooler.max_c}
              placeholder={String(cooler.target_c ?? '')}
              value={target}
              onChange={(event) => setTarget(event.target.value)}
            />
          </label>
          <button
            type="submit"
            disabled={checking || busy || degrees === null || !fits(degrees, cooler.min_c, cooler.max_c)}
          >
            Cool
          </button>
          <button
            type="button"
            disabled={busy || cooler.target_c === null}
            onClick={() => void send({ command: 'cooler_off' })}
          >
            Cooler off
          </button>
        </form>
      )}
      <CommandError failure={failure} />
    </div>
  );
}

const NUDGE = 100;

function FocuserControls({ device, state }: { device: DeviceSummary; state: FocuserState }) {
  const { busy, failure, send, checking } = useCommand(device);
  const [target, setTarget] = useState('');
  const position = parse(target);
  const valid = (to: number) => Number.isInteger(to) && to >= 0 && to <= state.max_position;
  const move = (to: number) => {
    if (!checking && !busy && valid(to)) void send({ command: 'move_focuser', position: to });
  };
  return (
    <div className="controls">
      <div className="row">
        <button type="button" disabled={checking || busy || !valid(state.position - NUDGE)} onClick={() => move(state.position - NUDGE)}>
          −{NUDGE}
        </button>
        <button type="button" disabled={checking || busy || !valid(state.position + NUDGE)} onClick={() => move(state.position + NUDGE)}>
          +{NUDGE}
        </button>
      </div>
      <form
        className="row"
        onSubmit={(event) => {
          event.preventDefault();
          if (position !== null) move(position);
        }}
      >
        <label>
          Position
          <input
            type="number"
            inputMode="numeric"
            min={0}
            max={state.max_position}
            aria-invalid={position !== null && !valid(position)}
            placeholder={String(state.position)}
            value={target}
            onChange={(e) => setTarget(e.target.value)}
          />
        </label>
        <button type="submit" disabled={checking || busy || position === null || !valid(position)}>
          Move
        </button>
      </form>
      {position !== null && !valid(position) && <p className="attention" role="status">Enter 0–{state.max_position}</p>}
      <AbortControl device={device} />
      <CommandError failure={failure} />
    </div>
  );
}

function RotatorControls({ device, state }: { device: DeviceSummary; state: RotatorState }) {
  const { busy, failure, send, checking } = useCommand(device);
  const [target, setTarget] = useState('');
  const degrees = parse(target);
  const { min_degrees: min, max_degrees: max } = state.travel;
  const allowed = degrees !== null && degrees >= min && degrees <= max && degrees < 360 &&
    ((min === 0 && max === 360) || Math.abs(degrees - state.degrees) < 180);
  return (
    <div className="controls">
      <div className="row">
        <label>
          Mechanical (°)
          <input type="number" inputMode="decimal" step="any" min={min} max={max} value={target}
            onChange={(e) => setTarget(e.target.value)} placeholder={state.degrees.toFixed(2)} />
        </label>
        <button type="button" disabled={checking || busy || state.moving || !allowed}
          onClick={() => allowed && void send({ command: 'rotate', degrees })}>Rotate</button>
        <AbortControl device={device} />
      </div>
      {target && !allowed && <p className="attention">Check travel · {min}° – {max}°</p>}
      <CommandError failure={failure} />
    </div>
  );
}

function FilterControls({ device, state }: { device: DeviceSummary; state: FilterWheelState }) {
  const { busy, failure, send, checking } = useCommand(device);
  return (
    <div className="controls">
      <div className="row filters" role="group" aria-label="Filter">
        {state.slots.map((name, slot) => (
          <button
            key={slot}
            type="button"
            aria-pressed={slot === state.current}
            disabled={checking || busy}
            onClick={() => void send({ command: 'select_filter', slot })}
          >
            {name}
          </button>
        ))}
      </div>
      <CommandError failure={failure} />
    </div>
  );
}

export default function DeviceControls({ device, showSlew = true }: { device: DeviceSummary; showSlew?: boolean }) {
  const { state } = device;
  const mayOperate = useMayOperate();
  if (device.class === 'switch') return <Power device={device} />;
  if (!mayOperate) return null;
  if (device.class === 'cover_calibrator') return <PanelControls device={device} />;
  switch (state?.class) {
    case 'mount':
      return <MountControls device={device} state={state} showSlew={showSlew} />;
    case 'camera':
      return (
        <>
          <ExposeControl camera={device} />
          <CameraSettings device={device} state={state} />
        </>
      );
    case 'focuser':
      return <FocuserControls device={device} state={state} />;
    case 'rotator':
      return <RotatorControls device={device} state={state} />;
    case 'filter_wheel':
      return <FilterControls device={device} state={state} />;
    case undefined:
      return null;
  }
}
