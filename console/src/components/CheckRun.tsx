import { useEffect, useRef, useState } from 'react';
import { X } from 'lucide-react';
import { checkExposures } from '../api/client';
import type { ExposureRequest, RunCheck, RunUse } from '../api/types';
import { duration, exposureTime, stepName } from '../format';
import { deviceName } from '../rig';
import { useRig } from '../hooks/useRig';

const labels: Record<RunUse, string> = {
  expose: 'Capture', path: 'Light path', filter: 'Filter', center: 'Centre',
  flip: 'Flip', guide: 'Guide', dither: 'Mount dither', pulse: 'Guide pulses', focus: 'AF', flat: 'Flats',
};

function time(seconds: number) {
  return seconds < 1 ? exposureTime(seconds) : duration(seconds);
}

function Report({ report }: { report: RunCheck }) {
  const { devices } = useRig();
  const { request, frames, min_seconds: low, max_seconds: high, deadline, warnings, blockers, claims } = report;
  const busy = claims.some(c => c.busy);
  const tone = blockers.length ? 'command-error' : warnings.length || busy ? 'check-caution' : 'complete';
  const status = blockers.length ? 'Blocked' : busy ? 'Equipment busy' : warnings.length ? 'Review' : 'Ready';
  return (
    <div className="check-report">
      <div className="row split">
        <strong className={tone} role="status">{status}</strong>
        <span className="muted">{new Date(report.checked_at_ms).toLocaleTimeString()}</span>
      </div>
      {blockers.map(reason => <p className="command-error" key={reason}>{reason}</p>)}
      {warnings.map(warning => <p className="check-caution" key={warning}>{warning}</p>)}
      <section>
        <h3>{frames} {frames === 1 ? 'frame' : 'frames'} · {time(low)}{high !== low && ` – ${time(high)}`} exposure</h3>
        {request.center_on?.name && <p>{request.center_on.name}</p>}
        <ol aria-label="Frame order">
          {request.steps.map((step, i) => <li key={i}>{step.count} × {stepName(step)}</li>)}
        </ol>
        {request.rounds > 1 && <p>{request.rounds} rounds</p>}
        {request.cooling && <p>Cool to {request.cooling.target_c} °C</p>}
        {request.guide?.dither && <p>Dither every {request.guide.dither.every}</p>}
        {request.mount_dither && <p>Mount dither every {request.mount_dither.every} · {request.mount_dither.radius_ms} ms · {request.mount_dither.settle_seconds} s settle</p>}
        {request.cloud_guard && <p>Cloud hold</p>}
        {deadline && <p>{deadline.reason} · {new Date(deadline.at_ms).toLocaleString()}</p>}
      </section>
      {claims.length > 0 && <section>
        <h3>Equipment</h3>
        <dl>
          {claims.map(c => {
            const device = devices.find(d => d.id === c.device);
            return (
              <div key={c.device}>
                <dt title={device?.name}>{device ? deviceName(device) : c.device}</dt>
                <dd>{c.uses.map(use => labels[use]).join(' · ')}
                  {!c.connected ? <span>Offline</span> : c.busy && <span>{c.held_by ?? 'Busy'}</span>}
                </dd>
              </div>
            );
          })}
        </dl>
      </section>}
    </div>
  );
}

function Dialog({ request, close }: { request: ExposureRequest; close: () => void }) {
  const dialog = useRef<HTMLDialogElement>(null);
  const [report, show] = useState<RunCheck>();
  const [error, fail] = useState('');
  useEffect(() => {
    const element = dialog.current!;
    if (element.showModal) element.showModal();
    else element.open = true;
    let open = true;
    checkExposures(request).then(r => { if (open) show(r); }, e => { if (open) fail(e.message); });
    return () => { open = false; element.close?.(); };
  }, [request]);
  return (
    <dialog ref={dialog} className="check-dialog" aria-label="Run check" onCancel={close}>
      <div className="row split">
        <h2>Run check</h2>
        <button type="button" onClick={close} aria-label="Close check"><X size={17} /></button>
      </div>
      {error ? <p className="command-error" role="alert">{error}</p>
        : report ? <Report report={report} /> : <p role="status">Checking…</p>}
    </dialog>
  );
}

export default function CheckRun({ request, disabled }: { request: ExposureRequest; disabled?: boolean }) {
  // Freeze the exact draft reviewed even if telemetry rerenders the editor.
  const [checked, check] = useState<ExposureRequest>();
  return (
    <>
      <button type="button" disabled={disabled} onClick={() => check(request)}>Check</button>
      {checked && <Dialog request={checked} close={() => check(undefined)} />}
    </>
  );
}

export function CheckSaved({ camera }: { camera: string }) {
  const { sequences } = useRig();
  const [name, choose] = useState('');
  const available = sequences.filter(s => s.request.camera === camera);
  const entry = available.find(s => s.name === name) ?? available[0];
  if (!entry) return <p className="empty">No runs</p>;
  return (
    <div className="row controls">
      <label>Sequence
        <select value={entry.name} onChange={e => choose(e.target.value)}>
          {available.map(s => <option key={s.name}>{s.name}</option>)}
        </select>
      </label>
      <CheckRun request={entry.request} />
    </div>
  );
}
