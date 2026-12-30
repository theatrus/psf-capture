import { useState } from 'react';
import type { DeviceSummary, MountState } from '../api/types';
import { useCommand } from '../hooks/useCommand';
import { homeBlocked, mountFault } from '../home';
import CommandError from './CommandError';

type Way = 'find_home' | 'set_home' | 'confirm_position';

/** What someone has to be sure of before the mount is sent or believed. */
const CHECKS: Record<Way, { name: string; check: string; go: string }> = {
  find_home: {
    name: 'Find home',
    check:
      'Position unknown. Check pier and cable clearance before moving the mount.',
    go: 'Start homing',
  },
  set_home: {
    name: 'Set home',
    check:
      'Verify counterweight down and telescope aimed at the pole. Save this position as home?',
    go: 'Confirm home',
  },
  confirm_position: {
    name: 'Confirm position',
    check:
      'Take a short light frame. Verify a small mount offset on Capture before trusting RA and Dec.',
    go: 'Trust coordinates',
  },
};

/** Sends a mount home, and has it trusted again once it has lost its
 *  position. */
export default function HomeControls({ device, state }: { device: DeviceSummary; state: MountState }) {
  const { busy, failure, send, checking } = useCommand(device);
  const [asked, setAsked] = useState<Way | null>(null);
  const { homing, can_set_home, position_state, slewing } = state;
  const lost = position_state === 'unknown';
  const ways: Way[] = [];
  if (homing === 'search' || (homing === 'go_to' && !lost)) ways.push('find_home');
  if (can_set_home && position_state !== 'known') ways.push('set_home');
  if (lost || (homeBlocked(device) && !state.controls)) ways.push('confirm_position');
  // the mount may have been found meanwhile, from here or elsewhere
  const way = asked && ways.includes(asked) ? asked : null;
  const start = (command: Way) => {
    setAsked(null);
    void send({ command });
  };
  if (mountFault(device)) {
    return <>
      {state.tracking && state.controls?.track !== false &&
        <button type="button" disabled={busy || slewing}
          onClick={() => void send({ command: 'tracking', enabled: false })}>Stop tracking</button>}
      <CommandError failure={failure} />
    </>;
  }
  if (device.position_check) {
    const ready = device.position_check.readings === 3 && !slewing && !state.tracking
      && device.connection.state === 'connected' && !checking && !busy;
    const confirm = ready && way === 'confirm_position';
    return <>
      <span className="muted">Reported · RA {state.ra_hours.toFixed(4)} h · Dec {state.dec_degrees.toFixed(3)}°
        {state.pier_side && ' · Pier ' + state.pier_side}
      </span>
      <div className="row">
        {state.tracking && state.controls?.track !== false && <button type="button" disabled={busy || slewing}
          onClick={() => void send({ command: 'tracking', enabled: false })}>Stop tracking</button>}
        {!confirm && <button type="button" disabled={!ready}
          onClick={() => setAsked('confirm_position')}>Verify position</button>}
      </div>
      {confirm && <div className="home-check" role="group" aria-label="Verify position">
        <p>Check the axes and pier side at the mount. Coordinates stay unchanged.</p>
        <div className="row">
          <button type="button" className="primary" onClick={() => start('confirm_position')}>Confirm position</button>
          <button type="button" onClick={() => setAsked(null)}>Cancel</button>
        </div>
      </div>}
      <CommandError failure={failure} />
    </>;
  }
  if (!ways.length) return null;
  return (
    <>
      <div className="row">
        {ways.map((command) => (
          <button
            key={command}
            type="button"
            disabled={checking || busy || slewing}
            aria-expanded={command === 'find_home' && !lost ? undefined : way === command}
            onClick={() => (command === 'find_home' && !lost ? start(command) : setAsked(command))}
          >
            {CHECKS[command].name}
          </button>
        ))}
      </div>
      {way && (
        <div className="home-check" role="group" aria-label={CHECKS[way].name}>
          <p>{CHECKS[way].check}</p>
          <div className="row">
            <button type="button" className="primary" disabled={checking || busy || slewing} onClick={() => start(way)}>
              {CHECKS[way].go}
            </button>
            <button type="button" onClick={() => setAsked(null)}>
              Cancel
            </button>
          </div>
        </div>
      )}
      <CommandError failure={failure} />
    </>
  );
}
