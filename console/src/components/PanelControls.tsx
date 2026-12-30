import { useState } from 'react';
import { Link } from 'react-router-dom';
import type { DeviceSummary } from '../api/types';
import { runEnded } from '../format';
import { planEnded } from '../plan';
import { useCommand } from '../hooks/useCommand';
import { useRig } from '../hooks/useRig';
import CommandError from './CommandError';

export default function PanelControls({ device, locked }: { device: DeviceSummary; locked?: boolean }) {
  const { devices, director, exposureRuns, link } = useRig();
  const { busy, failure, send, checking } = useCommand(device);
  const [level, setLevel] = useState<string | null>(null);
  const state = device.state?.class === 'cover_calibrator' ? device.state : null;
  const active = exposureRuns.some(r => !runEnded(r.stage) && r.stage.stage !== 'paused')
    || (director?.run && !planEnded(director.run.stage) && director.run.stage.stage !== 'paused');
  const mount = devices.find(d => d.class === 'mount');
  const parked = !mount || (mount.connection.state === 'connected' && mount.state?.class === 'mount' &&
    mount.state.parked && !mount.state.tracking && !mount.state.slewing && mount.state.position_state !== 'unknown');
  const pathBusy = devices.some(d => d.class === 'camera' && d.looks_through.includes(device.id) && (d.running || d.held_by));
  const blocked = checking || locked || active || pathBusy || busy || link !== 'live' || device.connection.state !== 'connected';
  const cover = state && state.cover !== 'absent';
  const lamp = state && state.lamp !== 'absent';
  const dark = !lamp || state.lamp === 'off';
  const closed = !cover || state.cover === 'closed';
  const canMove = cover && !blocked && parked && dark && ['open', 'closed', 'unknown'].includes(state.cover);
  const max = state?.max_brightness ?? 0;
  const value = level ?? (state?.brightness ? String(state.brightness) : '');
  const valid = /^\d+$/.test(value) && Number(value) >= 1 && Number(value) <= max;
  const lit = state?.lamp === 'ready';
  const needsStop = !state || state.cover === 'moving' || state.cover === 'unknown' || state.cover === 'error'
    || state.lamp === 'changing' || device.running?.command === 'cover' || device.running?.command === 'lamp';
  const hint = active ? 'Pause first' : cover && !parked ? <Link to="/mount">Park first</Link> : cover && !dark && !lit ? 'Turn lamp off'
    : lamp && !closed && state.cover === 'open' ? 'Close before lighting' : null;
  return (
    <div className="controls panel-controls">
      {cover && (
        <div className="panel-actions">
          <button type="button" disabled={!canMove || state.cover === 'open'}
            onClick={() => void send({ command: 'cover', open: true })}>Open cover</button>
          <button type="button" disabled={!canMove || state.cover === 'closed'}
            onClick={() => void send({ command: 'cover', open: false })}>Close cover</button>
        </div>
      )}
      {lamp && (
        <label>Brightness{max > 0 && ` · 1–${max}`}
          <input type="number" min="1" max={max} step="1" inputMode="numeric" value={value} disabled={!!blocked}
            onChange={e => setLevel(e.target.value)} />
        </label>
      )}
      <div className="panel-actions">
        {lamp && (
          <>
            <button type="button" disabled={!!blocked || !valid || !closed || (!dark && !lit) || (lit && Number(value) === state.brightness)}
              onClick={() => void send({ command: 'lamp', brightness: Number(value) })}>{lit ? 'Set level' : 'Lamp on'}</button>
            <button type="button" onClick={() => void send({ command: 'lamp', brightness: 0 })}>Lamp off</button>
          </>
        )}
        {needsStop && <button type="button" className="abort-button" onClick={() => void send({ command: 'abort' })}>Stop panel</button>}
      </div>
      {hint && <span className="muted">{hint}</span>}
      {state && [state.cover, state.lamp].includes('error') && <span className="attention">Check panel</span>}
      <CommandError failure={failure} />
    </div>
  );
}
