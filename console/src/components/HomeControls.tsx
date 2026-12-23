import { useState } from 'react';
import type { DeviceSummary, MountState } from '../api/types';
import { useCommand } from '../hooks/useCommand';
import CommandError from './CommandError';

type Way = 'find_home' | 'set_home' | 'confirm_position';

/** What someone has to be sure of before the mount is sent or believed. */
const CHECKS: Record<Way, { name: string; check: string; go: string }> = {
  find_home: {
    name: 'Find home',
    check:
      'The mount will turn on its own to look for its home sensors. It does not know where it is, so nothing keeps it off the pier or the cables. Can it turn freely?',
    go: 'Search for home',
  },
  set_home: {
    name: 'Set home',
    check:
      'The mount will take where it stands now as home. Is its counterweight down, and does the telescope point at the pole?',
    go: 'It stands at home',
  },
  confirm_position: {
    name: 'Confirm position',
    check:
      'The mount will trust the RA and Dec it reports. Take a short light first: on the Image page, "Mount off by" has to be small. Is it?',
    go: 'It is right',
  },
};

/** Sends a mount home, and has it trusted again once it has lost its
 *  position. */
export default function HomeControls({ device, state }: { device: DeviceSummary; state: MountState }) {
  const { busy, failure, send } = useCommand(device);
  const [asked, setAsked] = useState<Way | null>(null);
  const { homing, can_set_home, position_state, slewing } = state;
  const lost = position_state === 'unknown';
  const ways: Way[] = [];
  if (homing === 'search' || (homing === 'go_to' && !lost)) ways.push('find_home');
  if (can_set_home && position_state !== 'known') ways.push('set_home');
  if (lost) ways.push('confirm_position');
  // the mount may have been found meanwhile, from here or elsewhere
  const way = asked && ways.includes(asked) ? asked : null;
  const start = (command: Way) => {
    setAsked(null);
    void send({ command });
  };
  if (!ways.length) return null;
  return (
    <>
      <div className="row">
        {ways.map((command) => (
          <button
            key={command}
            type="button"
            disabled={busy || slewing}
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
            <button type="button" className="primary" disabled={busy || slewing} onClick={() => start(way)}>
              {CHECKS[way].go}
            </button>
            <button type="button" onClick={() => setAsked(null)}>
              Not now
            </button>
          </div>
        </div>
      )}
      <CommandError failure={failure} />
    </>
  );
}
