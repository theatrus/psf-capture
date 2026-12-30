import { useState } from 'react';
import { Repeat2 } from 'lucide-react';
import { startLoop } from '../api/client';
import { useRecoveryHold, useRig } from '../hooks/useRig';
import { useSend } from '../hooks/useSend';
import { pathBlocked } from '../reservations';
import { activeLoop, panelBlock } from '../rig';
import LoopControls from './LoopControls';
import type { DeviceSummary, ImageType } from '../api/types';
import { useCommand } from '../hooks/useCommand';
import { words } from '../format';
import AbortControl from './AbortControl';
import CommandError from './CommandError';

const TYPES: ImageType[] = ['light', 'dark', 'flat', 'bias'];

export default function ExposeControl({ camera, test = false, blocked = false, toolbar = false }: {
  camera: DeviceSummary;
  test?: boolean;
  blocked?: boolean;
  toolbar?: boolean;
}) {
  const { cameraLoops, link, devices, session } = useRig();
  const preview = activeLoop(cameraLoops, camera.id);
  const latest = cameraLoops.find(p => p.request.camera === camera.id);
  const loop = useSend();
  const { busy, failure, send, checking } = useCommand(camera);
  const held = useRecoveryHold();
  const [seconds, setSeconds] = useState('2');
  const [type, setType] = useState<ImageType>('light');
  const [save, setSave] = useState(!test);
  const value = Number(seconds);
  const exposing = camera.running?.command === 'expose';
  const panel = panelBlock(devices, camera.id, { image_type: type });
  const disabled = checking || blocked || busy || !!panel || pathBlocked(devices, camera.id, session) || loop.sending || link !== 'live' || !(value > 0);
  if (preview) {
    return (
      <div className="controls loop-active">
        <span>{words(preview.request.image_type)} · {preview.request.seconds} s · {preview.frames} {preview.frames === 1 ? 'preview' : 'previews'} · Unsaved</span>
        {!toolbar && <LoopControls camera={camera} preview={preview} />}
      </div>
    );
  }
  return (
    <form
      className="controls exposure"
      onSubmit={(event) => {
        event.preventDefault();
        if (disabled || (save && held)) return;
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
        <div className="expose-actions">
          <button type="button" disabled={disabled || value > 3600} title="Repeat unsaved previews" aria-label="Loop" aria-description="Previews are always unsaved"
            onClick={() => void loop.send(() => startLoop({ camera: camera.id, seconds: value, image_type: type }))}>
            <Repeat2 size={16} aria-hidden="true" /> Loop <small>Unsaved</small>
          </button>
          <button type="submit" className="primary" disabled={disabled || (save && held)}>
            {camera.held_by ? `Busy · ${camera.held_by}` : busy ? (exposing || !camera.running ? 'Exposing' : 'Busy') : test && !save ? 'Test frame' : 'Expose'}
          </button>
        </div>
        {!test && <AbortControl device={camera} />}
      </div>
      {held && !checking && save && <p className="attention">Uncheck Save to preview</p>}
      {panel && !busy && <p className="attention">{words(type)} · {panel}</p>}
      {value > 3600 && <p className="muted">Loop limit · 3,600 s</p>}
      {loop.error && <p className="command-error" role="alert">{loop.error}</p>}
      {!busy && latest?.stage.stage === 'failed' && <p className="command-error" role="alert">Loop stopped · {latest.stage.reason}</p>}
      <CommandError failure={failure} />
    </form>
  );
}
