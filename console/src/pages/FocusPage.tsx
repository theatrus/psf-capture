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
    <div className="focus-settings">
      <form
        className="panel controls focus-form"
        aria-label="Autofocus"
        onSubmit={(event) => {
          event.preventDefault();
          if (complete && !sending) void send(() => startAutofocus(request));
        }}
      >
        <h3>{cameras.length === 1 ? cameras[0].name : 'Autofocus'}</h3>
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
        <div className="row equal-fields">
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
            Step size
            <input type="number" inputMode="numeric" value={step} onChange={(e) => setStep(e.target.value)} />
          </label>
          <label>
            Points/side
            <input type="number" inputMode="numeric" value={side} onChange={(e) => setSide(e.target.value)} />
          </label>
        </div>
        <p className="muted">Aim for 2–4× the focused star size at both ends.</p>
        <div className="row split">
          <label className="check">
            <input type="checkbox" checked={save} onChange={(e) => setSave(e.target.checked)} />
            Save frames
          </label>
          <button type="submit" className="primary" disabled={sending || !complete}>
            Autofocus
          </button>
        </div>
        {error && (
          <p className="command-error" role="alert">
            {error}
          </p>
        )}
      </form>
      <FocusTriggers key={camera} request={request} complete={complete} />
    </div>
  );
}

function Cancel() {
  const { sending, error, send } = useSend();
  return (
    <div className="controls">
      <div className="row">
        <button type="button" disabled={sending} onClick={() => void send(cancelAutofocus)}>
          Cancel & return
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
    ...(reason ? [['Trigger', focusReason(reason)] as [string, string]] : []),
    ...(start_hfr !== null ? [['Initial HFR', `${start_hfr.toFixed(2)} px`] as [string, string]] : []),
    ...(stage.stage === 'focused' ? [['Final HFR', `${stage.hfr.toFixed(2)} px`] as [string, string]] : []),
    ...(curve
      ? ([
          [
            'Best position',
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
    <section className="panel report" aria-label={focusEnded(stage) ? 'Last run' : 'Active run'}>
      {focusEnded(stage) && <h3>Last run</h3>}
      <p className={`notice ${tone ? `notice-${tone}` : 'focus-stage'}`} role="status">
        {text}
      </p>
      {reason && !focusEnded(stage) && (
        <p className="muted">Light pending. Cancel to use the previous focus.</p>
      )}
      {not_saved && (
        <p className="notice notice-error" role="status">
          Save incomplete. {not_saved}.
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
          Folder · {folder}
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
    return <p className="empty">{loaded ? 'No camera with focuser' : 'Connecting…'}</p>;
  }
  const running = autofocus && !focusEnded(autofocus.stage);
  return (
    <div className="workspace focus">
      {mayOperate && (running ? <Cancel /> : cameras.length > 0 && <StartForm cameras={cameras} last={autofocus?.request} />)}
      {autofocus ? <Report run={autofocus} /> : !mayOperate && <p className="empty">No focus data</p>}
    </div>
  );
}
