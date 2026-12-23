import { useState } from 'react';
import type { DeviceSummary, FilterWheelState, FocuserState, MountState } from '../api/types';
import { useCommand } from '../hooks/useCommand';
import { useMayOperate } from '../hooks/useRig';
import AbortControl from './AbortControl';
import CommandError from './CommandError';
import ExposeControl from './ExposeControl';
import HomeControls from './HomeControls';

/** A field's number, or null while it holds none. */
const parse = (text: string) => (text.trim() === '' || Number.isNaN(Number(text)) ? null : Number(text));

function MountControls({ device, state }: { device: DeviceSummary; state: MountState }) {
  const { busy, failure, send } = useCommand(device);
  const [ra, setRa] = useState('');
  const [dec, setDec] = useState('');
  const [raHours, decDegrees] = [parse(ra), parse(dec)];
  return (
    <div className="controls">
      <div className="row">
        <button
          type="button"
          disabled={busy}
          onClick={() => void send(state.parked ? { command: 'unpark' } : { command: 'park' })}
        >
          {state.parked ? 'Unpark' : 'Park'}
        </button>
        <button
          type="button"
          disabled={busy}
          onClick={() => void send({ command: 'tracking', enabled: !state.tracking })}
        >
          {state.tracking ? 'Stop tracking' : 'Track'}
        </button>
      </div>
      <form
        className="row"
        onSubmit={(event) => {
          event.preventDefault();
          if (raHours !== null && decDegrees !== null) {
            void send({ command: 'slew', ra_hours: raHours, dec_degrees: decDegrees });
          }
        }}
      >
        <label>
          RA, hours
          <input type="number" inputMode="decimal" step="any" value={ra} onChange={(e) => setRa(e.target.value)} />
        </label>
        {/* No inputMode: a phone's decimal pad has no minus sign. */}
        <label>
          Dec, degrees
          <input type="number" step="any" value={dec} onChange={(e) => setDec(e.target.value)} />
        </label>
        <button type="submit" disabled={busy || raHours === null || decDegrees === null}>
          Slew
        </button>
      </form>
      <HomeControls device={device} state={state} />
      <AbortControl device={device} />
      <CommandError failure={failure} />
    </div>
  );
}

const NUDGE = 100;

function FocuserControls({ device, state }: { device: DeviceSummary; state: FocuserState }) {
  const { busy, failure, send } = useCommand(device);
  const [target, setTarget] = useState('');
  const position = parse(target);
  const move = (to: number) => void send({ command: 'move_focuser', position: Math.round(to) });
  return (
    <div className="controls">
      <div className="row">
        <button type="button" disabled={busy} onClick={() => move(state.position - NUDGE)}>
          −{NUDGE}
        </button>
        <button type="button" disabled={busy} onClick={() => move(state.position + NUDGE)}>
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
            placeholder={String(state.position)}
            value={target}
            onChange={(e) => setTarget(e.target.value)}
          />
        </label>
        <button type="submit" disabled={busy || position === null}>
          Move
        </button>
      </form>
      <AbortControl device={device} />
      <CommandError failure={failure} />
    </div>
  );
}

function FilterControls({ device, state }: { device: DeviceSummary; state: FilterWheelState }) {
  const { busy, failure, send } = useCommand(device);
  return (
    <div className="controls">
      <div className="row" role="group" aria-label="Filter">
        {state.slots.map((name, slot) => (
          <button
            key={slot}
            type="button"
            aria-pressed={slot === state.current}
            disabled={busy}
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

export default function DeviceControls({ device }: { device: DeviceSummary }) {
  const { state } = device;
  if (!useMayOperate()) return null;
  switch (state?.class) {
    case 'mount':
      return <MountControls device={device} state={state} />;
    case 'camera':
      return <ExposeControl camera={device} />;
    case 'focuser':
      return <FocuserControls device={device} state={state} />;
    case 'filter_wheel':
      return <FilterControls device={device} state={state} />;
    case undefined:
      return null;
  }
}
