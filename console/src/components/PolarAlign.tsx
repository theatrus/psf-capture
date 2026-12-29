import { useState } from 'react';
import { Link } from 'react-router-dom';
import { alignPolar } from '../api/client';
import type { DeviceSummary, PolarAlignment, PolarStage } from '../api/types';
import { angle, guideEnded, polarActive, runEnded } from '../format';
import { useMayOperate, useRig } from '../hooks/useRig';
import { useSend } from '../hooks/useSend';
import { planEnded } from '../plan';
import { mostEquipped } from '../rig';
import { flipBusy, flipHeld } from '../flip';

function status(stage: PolarStage) {
  switch (stage.stage) {
    case 'solving': return `Solve ${stage.point}/3`;
    case 'slewing': return `Slew ${stage.point}/3`;
    case 'adjusting': return 'Adjust mount';
    case 'done': return 'Finished';
    case 'failed': return 'Failed';
    case 'stopped': return 'Stopped';
  }
}

function Move({ label, amount, directions }: { label: string; amount: number; directions: [string, string] }) {
  const size = Math.abs(amount) * 60;
  const sign = size < 0.5 ? '' : amount > 0 ? '+' : '−';
  return <div className="polar-move">
    <span>{label}</span>
    <strong>{sign}{angle(size)}</strong>
    <span>{!sign ? 'Hold' : directions[amount > 0 ? 0 : 1]}</span>
  </div>;
}

function Reading({ report }: { report: PolarAlignment }) {
  const { current, before, solves, stage } = report;
  const live = useRig().link === 'live';
  return <>
    <div className="polar-status" role="status">
      <strong>{status(stage)}</strong>
      {current && <span>Frame {solves}</span>}
    </div>
    {stage.stage === 'failed' && <p role="alert" className="command-error">{stage.reason}</p>}
    {current && before && <>
      {live && stage.stage === 'adjusting' && <div className="polar-moves">
        <Move label="Altitude" amount={current.raise_arcmin} directions={['↑ Raise', '↓ Lower']} />
        <Move label="Azimuth" amount={current.east_arcmin} directions={['East', 'West']} />
      </div>}
      <div className="polar-status">
        <span>Start {angle(before.error_arcmin * 60)}</span>
        <strong>{stage.stage === 'done' ? 'Final' : stage.stage === 'adjusting' && live ? 'Error' : 'Last'} {angle(current.error_arcmin * 60)}</strong>
      </div>
    </>}
  </>;
}

function Setup({ cameras }: { cameras: DeviceSummary[] }) {
  const { devices, siteConfigured, exposureRuns, guiding, director, polar, safety } = useRig();
  const [id, setId] = useState(polar?.request.camera ?? '');
  const camera = cameras.find((c) => c.id === id) ?? mostEquipped(cameras);
  const mount = devices.find((d) => d.class === 'mount' && camera.looks_through.includes(d.id));
  const state = mount?.state?.class === 'mount' ? mount.state : null;
  const [seconds, setSeconds] = useState(String(polar?.request.seconds ?? 2));
  const [step, setStep] = useState(String(Math.abs(polar?.request.step_degrees ?? 20)));
  const [east, setEast] = useState((polar?.request.step_degrees ?? 20) > 0);
  const { sending, send, error } = useSend();
  const managed = director?.run?.stage;
  const busy = exposureRuns.some((r) => !runEnded(r.stage) && r.stage.stage !== 'paused')
    || (managed && !planEnded(managed) && managed.stage !== 'paused');
  const blocked = busy ? 'Pause run' : guiding && !guideEnded(guiding.stage) ? 'Stop guiding'
    : flipBusy(safety?.rehearsal) || flipHeld(safety?.rehearsal) ? 'Check flip'
    : camera.connection.state !== 'connected' ? 'Connect camera'
    : !state || mount?.connection.state !== 'connected' ? 'Connect mount'
    : state.position_state === 'unknown' ? 'Verify position'
    : state.parked ? 'Unpark first' : state.slewing ? 'Wait for slew'
    : !state.tracking ? 'Start tracking' : null;
  const valid = +step >= 10 && +step <= 40 && +seconds >= 0.1 && +seconds <= 30;
  const request = { camera: camera.id, seconds: +seconds, step_degrees: +step * (east ? 1 : -1) };
  if (!siteConfigured) return <Link to="/setup">Set site</Link>;
  return <form aria-label="Polar settings" className="polar-form" onSubmit={(e) => {
    e.preventDefault();
    if (valid && !blocked && !sending) void send(() => alignPolar({ action: 'start', request }));
  }}>
    <div className="row">
      {cameras.length > 1 && <label className="polar-camera">Camera
        <select value={camera.id} onChange={(e) => setId(e.target.value)}>
          {cameras.map((c) => <option key={c.id} value={c.id}>{c.name}</option>)}
        </select>
      </label>}
      <label>Exposure (s)
        <input type="number" inputMode="decimal" min={0.1} max={30} step="any" value={seconds} onChange={(e) => setSeconds(e.target.value)} />
      </label>
    </div>
    <div className="row">
      <label>RA step (°)
        <input type="number" inputMode="decimal" min={10} max={40} step="any" value={step} onChange={(e) => setStep(e.target.value)} />
      </label>
      <label>Direction
        <select value={east ? 'east' : 'west'} onChange={(e) => setEast(e.target.value === 'east')}>
          <option value="east">East</option>
          <option value="west">West</option>
        </select>
      </label>
    </div>
    <div className="polar-status">
      <span>{blocked ?? (valid ? `2 × ${+step}° ${east ? 'east' : 'west'}` : 'Check values')}</span>
      <button type="submit" className="primary" disabled={sending || !valid || !!blocked}>Start alignment</button>
    </div>
    {error && <p role="alert" className="command-error">{error}</p>}
  </form>;
}

export function PolarAlign({ cameras }: { cameras: DeviceSummary[] }) {
  const { polar } = useRig();
  const mayOperate = useMayOperate();
  const { sending, send, error } = useSend();
  if (polar && polarActive(polar)) {
    const act = (action: 'stop' | 'finish') => void send(() => alignPolar({ action, started_at_ms: polar.started_at_ms }));
    return <section className="panel controls polar" aria-label="Polar alignment">
      <h3>Polar alignment</h3>
      {mayOperate && <div className="polar-actions">
        <button type="button" className="danger" disabled={sending} onClick={() => act('stop')}>Stop alignment</button>
        {polar.stage.stage === 'adjusting' && <button type="button" className="primary" disabled={sending} onClick={() => act('finish')}>Finish</button>}
      </div>}
      <Reading report={polar} />
      {error && <p role="alert" className="command-error">{error}</p>}
    </section>;
  }
  if ((!mayOperate || !cameras.length) && !polar) return null;
  return <details key={polar?.started_at_ms ?? 0} className="panel controls" open={!!polar}>
    <summary>Polar alignment</summary>
    <div className="polar">
      {polar && <Reading report={polar} />}
      {mayOperate && cameras.length > 0 && <Setup cameras={cameras} />}
    </div>
  </details>;
}
