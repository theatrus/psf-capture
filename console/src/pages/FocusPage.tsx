import { useState } from 'react';
import { cancelAutofocus, startAutofocus } from '../api/client';
import type { AutofocusRequest, AutofocusRun, DeviceSummary } from '../api/types';
import FocusChart, { FocusTable } from '../components/FocusChart';
import FocusTriggers from '../components/FocusTriggers';
import { focusReason, focusStage, focusEnded } from '../format';
import { useMayOperate, useRig } from '../hooks/useRig';
import { useSend } from '../hooks/useSend';

function StartForm({ cameras, last }: { cameras: DeviceSummary[]; last: AutofocusRequest | undefined }) {
  // the last run's settings, since they belong to the telescope
  const known = cameras.some((c) => c.id === last?.camera);
  const [camera, setCamera] = useState(known ? last!.camera : cameras[0].id);
  const [seconds, setSeconds] = useState(String(last?.seconds ?? 2));
  const [step, setStep] = useState(String(last?.step ?? 100));
  const [side, setSide] = useState(String(last?.side ?? 4));
  const [save, setSave] = useState(last?.save ?? true);
  const { sending, error, send } = useSend();
  const request = { camera, seconds: Number(seconds), step: Number(step), side: Number(side), save };
  const whole = Number.isInteger(request.step) && Number.isInteger(request.side);
  const complete = whole && request.seconds > 0 && request.step > 0 && request.side > 0;
  return (
    <>
      <form
        className="controls"
        onSubmit={(event) => {
          event.preventDefault();
          void send(() => startAutofocus(request));
        }}
      >
        <div className="row">
          {cameras.length > 1 && (
            <label>
              Camera
              <select value={camera} onChange={(e) => setCamera(e.target.value)}>
                {cameras.map((c) => (
                  <option key={c.id} value={c.id}>
                    {c.name}
                  </option>
                ))}
              </select>
            </label>
          )}
          <label>
            Seconds
            <input
              type="number"
              inputMode="decimal"
              step="any"
              value={seconds}
              onChange={(e) => setSeconds(e.target.value)}
            />
          </label>
          <label>
            Step
            <input type="number" inputMode="numeric" value={step} onChange={(e) => setStep(e.target.value)} />
          </label>
          <label>
            Points each side
            <input type="number" inputMode="numeric" value={side} onChange={(e) => setSide(e.target.value)} />
          </label>
          <label className="check">
            <input type="checkbox" checked={save} onChange={(e) => setSave(e.target.checked)} />
            Save frames
          </label>
          <button type="submit" className="primary" disabled={sending || !complete}>
            Autofocus
          </button>
        </div>
        <p className="muted">
          Step is how far the focuser moves between points. The stars at the ends of the curve should be 2 to 4 times
          larger than in focus.
        </p>
        {error && (
          <p className="command-error" role="alert">
            {error}
          </p>
        )}
      </form>
      <FocusTriggers key={camera} request={request} complete={complete} />
    </>
  );
}

function Cancel() {
  const { sending, error, send } = useSend();
  return (
    <div className="controls">
      <div className="row">
        <button type="button" disabled={sending} onClick={() => void send(cancelAutofocus)}>
          Cancel and go back
        </button>
      </div>
      {error && (
        <p className="command-error" role="alert">
          {error}
        </p>
      )}
    </div>
  );
}

function Report({ run }: { run: AutofocusRun }) {
  const { curve, start_hfr, filter, temperature_c, stage, folder, not_saved, reason } = run;
  const started = new Date(run.started_at_ms);
  const facts: [string, string][] = [
    ['Started', `${started.toLocaleString()}, at ${run.start_position}`],
    ...(reason ? [['By itself, as', focusReason(reason)] as [string, string]] : []),
    ...(start_hfr !== null ? [['HFR at the start', `${start_hfr.toFixed(2)} px`] as [string, string]] : []),
    ...(stage.stage === 'focused' ? [['HFR now', `${stage.hfr.toFixed(2)} px`] as [string, string]] : []),
    ...(curve
      ? ([
          [
            'Curve’s best focus',
            curve.position_error === null
              ? curve.position.toFixed(0)
              : `${curve.position.toFixed(0)} ± ${curve.position_error.toFixed(curve.position_error < 10 ? 1 : 0)}`,
          ],
          ['R²', curve.r_squared.toFixed(3)],
        ] as [string, string][])
      : []),
    ...(filter ? [['Filter', filter] as [string, string]] : []),
    ...(temperature_c !== null ? [['Focuser', `${temperature_c.toFixed(1)} °C`] as [string, string]] : []),
  ];
  const { text, tone } = focusStage(stage);
  return (
    <section className="focus-run" aria-label={focusEnded(stage) ? 'Last run' : 'Run under way'}>
      <p className={`notice ${tone ? `notice-${tone}` : 'focus-stage'}`} role="status">
        {text}
      </p>
      {reason && !focusEnded(stage) && (
        <p className="muted">A light waits for this run. If you cancel the run, the light is taken at the old focus.</p>
      )}
      {not_saved && (
        <p className="notice notice-error" role="status">
          Not every frame or report was saved. {not_saved}.
        </p>
      )}
      {run.points.length > 0 && <FocusChart run={run} />}
      <dl className="frame-facts">
        {facts.map(([name, value]) => (
          <div key={name}>
            <dt>{name}</dt>
            <dd>{value}</dd>
          </div>
        ))}
      </dl>
      {folder && (
        <p className="muted focus-folder">
          Frames{focusEnded(stage) && ' and report'} in the image folder, under {folder}
        </p>
      )}
      {run.points.length > 0 && <FocusTable run={run} />}
    </section>
  );
}

export default function FocusPage() {
  const { devices, autofocus, loaded } = useRig();
  const mayOperate = useMayOperate();
  const focusers = devices.filter((d) => d.class === 'focuser').map((d) => d.id);
  const cameras = devices.filter((d) => d.looks_through.some((id) => focusers.includes(id)));
  if (!cameras.length && !autofocus) {
    return <p className="empty">{loaded ? 'The rig has no camera with a focuser.' : 'Waiting for the daemon.'}</p>;
  }
  const running = autofocus && !focusEnded(autofocus.stage);
  return (
    <div className="focus-page">
      {mayOperate && (running ? <Cancel /> : cameras.length > 0 && <StartForm cameras={cameras} last={autofocus?.request} />)}
      {autofocus ? <Report run={autofocus} /> : <p className="empty">No autofocus run yet.</p>}
    </div>
  );
}
