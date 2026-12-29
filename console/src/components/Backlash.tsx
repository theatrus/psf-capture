import { useState } from 'react';
import { Download } from 'lucide-react';
import { measureBacklash } from '../api/client';
import type { AutofocusRequest, AutofocusRun, BacklashEstimate, FocusAdvice } from '../api/types';
import { saveJSON } from '../download';
import { useRig } from '../hooks/useRig';
import { useSend } from '../hooks/useSend';
import { focusEnded, runEnded } from '../format';
import { planEnded } from '../plan';
import FocusChart, { FocusTable } from './FocusChart';

export default function Backlash({ request, disabled }: { request: AutofocusRequest; disabled: boolean }) {
  const { devices, director, exposureRuns } = useRig();
  const [firmware, setFirmware] = useState('');
  const [pairs, setPairs] = useState(2);
  const { sending, error, send } = useSend();
  const plan = director?.run;
  const active = plan && !planEnded(plan.stage) && plan.stage.stage !== 'paused'
    || exposureRuns.some(r => !runEnded(r.stage) && r.stage.stage !== 'paused');
  const path = devices.find(d => d.id === request.camera)?.looks_through;
  const state = devices.find(d => d.class === 'focuser' && path?.includes(d.id))?.state;
  const at = state?.class === 'focuser' ? state : null;
  const travel = request.step * request.side + Math.max(request.step * 2, at?.overshoot ?? 0);
  const problem = active ? 'Pause first' : !at ? 'Connect focuser' : at.moving ? 'Wait for focuser'
    : !disabled && (at.position < travel || at.position + travel > at.max_position) ? 'Out of travel' : '';
  const frames = pairs * 2 * (2 * request.side + 1);
  return (
    <details className="backlash-test">
      <summary>Backlash</summary>
      <div className="controls">
        <p>Start near best focus. Test both directions and return.</p>
        <div className="row equal-fields">
          <label>Sweep pairs
            <select value={pairs} onChange={e => setPairs(Number(e.target.value))}>
              <option>2</option><option>3</option>
            </select>
          </label>
          <label>Firmware correction
            <select value={firmware} onChange={e => setFirmware(e.target.value)}>
              <option value="">Unknown</option><option value="off">Off</option><option value="on">On</option>
            </select>
          </label>
        </div>
        {at && !disabled && <p className="muted">{frames} frames · {at.position - travel}–{at.position + travel} steps</p>}
        {problem && <p className="notice">{problem}</p>}
        <button type="button" disabled={disabled || !!problem || sending}
          onClick={() => void send(() => measureBacklash({ request, pairs, firmware: firmware ? firmware === 'on' : null }))}>
          Measure backlash
        </button>
        {error && <p className="command-error" role="alert">{error}</p>}
      </div>
    </details>
  );
}

const label = (d: string) => d === 'outward' ? 'Outward' : 'Inward';

export function Suggestions({ advice, estimate }: { advice: FocusAdvice; estimate?: BacklashEstimate }) {
  const { step, seconds, snr20, relative_error, step_limited, exposure_limited } = advice;
  return (
    <section className="focus-advice" aria-label="Suggestions">
      <p className="muted">Suggested settings · Review only</p>
      <dl className="frame-facts">
        {estimate?.overshoot != null && <>
          <div><dt>Approach</dt><dd>{label(estimate.approach)}</dd></div>
          <div><dt>Overshoot</dt><dd>{estimate.overshoot} steps</dd></div>
        </>}
        <div><dt>AF step</dt><dd>{step} steps{step_limited && ' · Capped'}</dd></div>
        <div><dt>Exposure</dt><dd>{Number(seconds.toPrecision(3))} s{exposure_limited && ' · Capped'}</dd></div>
        <div><dt title="20th brightest star">Star 20 SNR</dt><dd>{snr20?.toFixed(1) ?? 'Few stars'}</dd></div>
        <div><dt title="Vertex uncertainty relative to the tested step">Fit error</dt>
          <dd>{relative_error == null ? 'Unknown' : (100 * relative_error).toFixed(1) + '% of step'}</dd>
        </div>
      </dl>
    </section>
  );
}

export function BacklashResults({ run }: { run: AutofocusRun }) {
  const [chosen, select] = useState(0);
  const test = run.backlash;
  if (!test) return null;
  const { estimate, sweeps, firmware, warning, direction, restored } = test;
  const leg = sweeps[chosen];
  const view = leg && { ...run, points: leg.points, curve: leg.curve };
  const done = focusEnded(run.stage);
  return (
    <section className="backlash-results controls" aria-label="Backlash">
      <div className="row split">
        <h3>Backlash</h3>
        {done && <button type="button" onClick={() => saveJSON('psf-backlash-' + run.started_at_ms, run)}>
          <Download size={16} aria-hidden="true" />Save JSON
        </button>}
      </div>
      {!done && direction && <p>Pair {Math.floor(sweeps.length / 2) + 1}/{test.pairs} · {label(direction)} · {run.points.length}/{2 * run.request.side + 1}</p>}
      {restored && <p className="muted">Returned to {run.start_position} · Firmware {firmware == null ? 'unknown' : firmware ? 'on' : 'off'}</p>}
      {estimate && run.stage.stage === 'calibrated' && (
        <>
          <strong>{estimate.steps.toFixed(1)} ± {estimate.uncertainty.toFixed(1)} steps</strong>
          <Suggestions estimate={estimate} advice={estimate.advice} />
        </>
      )}
      {warning && <p className="notice" role="status">{warning}</p>}
      {!!sweeps.length && (
        <div className="sweep-grid">
          {sweeps.map((s, i) => (
            <button type="button" key={i} disabled={!done} aria-pressed={done && chosen === i}
              onClick={() => select(i)}>
              <span>{Math.floor(i / 2) + 1} · {label(s.direction)}</span>
              <strong>{s.curve?.position.toFixed(1) ?? '—'}</strong>
            </button>
          ))}
        </div>
      )}
      {done && view && (
        <>
          {view.curve && <p className="muted">HFR {view.curve.hfr.toFixed(2)} px · R² {view.curve.r_squared.toFixed(3)}</p>}
          <FocusChart run={view} key={chosen} />
          <FocusTable run={view} />
        </>
      )}
    </section>
  );
}
