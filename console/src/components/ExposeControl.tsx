import { useState } from 'react';
import type { DeviceSummary, ImageType } from '../api/types';
import { useCommand } from '../hooks/useCommand';
import { words } from '../format';
import AbortControl from './AbortControl';
import CommandError from './CommandError';

const TYPES: ImageType[] = ['light', 'dark', 'flat', 'bias'];

export default function ExposeControl({ camera, test = false, blocked = false }: { camera: DeviceSummary; test?: boolean; blocked?: boolean }) {
  const { busy, failure, send } = useCommand(camera);
  const [seconds, setSeconds] = useState('2');
  const [type, setType] = useState<ImageType>('light');
  const [save, setSave] = useState(!test);
  const value = Number(seconds);
  const exposing = camera.running?.command === 'expose';
  return (
    <form
      className="controls exposure"
      onSubmit={(event) => {
        event.preventDefault();
        if (blocked || busy || !(value > 0)) return;
        void send({ command: 'expose', seconds: value, image_type: type, save });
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
        <label>
          Type
          <select value={type} onChange={(event) => setType(event.target.value as ImageType)}>
            {TYPES.map((t) => (
              <option key={t} value={t}>
                {words(t)}
              </option>
            ))}
          </select>
        </label>
        <label className="check">
          <input type="checkbox" checked={save} onChange={(event) => setSave(event.target.checked)} />
          Save
        </label>
        <button type="submit" className="primary" disabled={blocked || busy || !(value > 0)}>
          {camera.held_by ? `Busy · ${camera.held_by}` : busy ? (exposing || !camera.running ? 'Exposing' : 'Busy') : test && !save ? 'Test frame' : 'Expose'}
        </button>
        {!test && <AbortControl device={camera} />}
      </div>
      <CommandError failure={failure} />
    </form>
  );
}
