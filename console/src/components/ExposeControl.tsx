import { useState } from 'react';
import type { DeviceSummary } from '../api/types';
import { useCommand } from '../hooks/useCommand';
import AbortControl from './AbortControl';
import CommandError from './CommandError';

export default function ExposeControl({ camera }: { camera: DeviceSummary }) {
  const { busy, failure, send } = useCommand(camera);
  const [seconds, setSeconds] = useState('2');
  const value = Number(seconds);
  return (
    <form
      className="controls"
      onSubmit={(event) => {
        event.preventDefault();
        void send({ command: 'expose', seconds: value });
      }}
    >
      <div className="row">
        <label>
          Seconds
          <input
            type="number"
            inputMode="decimal"
            step="any"
            value={seconds}
            onChange={(event) => setSeconds(event.target.value)}
          />
        </label>
        <button type="submit" className="primary" disabled={busy || !(value > 0)}>
          {busy ? 'Exposing' : 'Expose'}
        </button>
        <AbortControl device={camera} />
      </div>
      <CommandError failure={failure} />
    </form>
  );
}
