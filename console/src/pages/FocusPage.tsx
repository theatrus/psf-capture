import { useState } from 'react';
import { cancelAutofocus, startAutofocus } from '../api/client';
import type { AutofocusRun, DeviceSummary } from '../api/types';
import FocusChart, { FocusTable } from '../components/FocusChart';
import Backlash, { BacklashResults, Suggestions } from '../components/Backlash';
import FocusTriggers from '../components/FocusTriggers';
import FocusStorage from '../components/FocusStorage';
import OffsetSettings from '../components/OffsetSettings';
import { planEnded } from '../plan';
import FocusFields from '../components/FocusFields';
import { useFocusSettings } from '../hooks/useFocusSettings';
import { focusReason, focusStage, focusEnded, runEnded } from '../format';
import { useMayOperate, useRig } from '../hooks/useRig';
import { useSend } from '../hooks/useSend';

function StartForm({ cameras }: { cameras: DeviceSummary[] }) {
  const { autofocus, exposureRuns, director } = useRig();
  const previous = cameras.find((c) => c.id === autofocus?.request.camera);
  const [camera, setCamera] = useState(previous?.id ?? cameras[0].id);
  const settings = useFocusSettings(camera);
  const { sending, error, send } = useSend();
  const { request, problem } = settings;
  const complete = !problem;
  const plan = director?.camera === camera && director.run;
  const active = !!(plan && !planEnded(plan.stage) && plan.stage.stage !== 'paused') || exposureRuns.some((r) => r.request.camera === camera && !runEnded(r.stage) && r.stage.stage !== 'paused');
  return (
    <div className="focus-settings">
      <form
        className="panel controls focus-form"
        aria-label="Autofocus"
        onSubmit={(event) => {
          event.preventDefault();
          if (complete && !active && !sending) void send(() => startAutofocus(request));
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
        <FocusFields settings={settings} />
        {active && <p className="muted">Pause to focus now.</p>}
        <button type="submit" className="primary" disabled={sending || !complete || active}>
          Autofocus
        </button>
        {error && (
          <p className="command-error" role="alert">
            {error}
          </p>
        )}
        <Backlash key={camera} request={request} disabled={!complete || sending} />
      </form>
      <FocusTriggers key={camera} request={request} complete={complete} />
      <OffsetSettings request={request} active={active} complete={complete} />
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
  const offset = run.offset;
  const single = !run.backlash || !focusEnded(stage);
  const facts: [string, string][] = [
    ['Started', `${started.toLocaleString()}, at ${run.start_position}`],
    ...(reason ? [['Trigger', focusReason(reason)] as [string, string]] : []),
    ...(start_hfr !== null ? [['Initial HFR', `${start_hfr.toFixed(2)} px`] as [string, string]] : []),
    ...(stage.stage === 'focused' ? [[offset?.mode === 'apply' ? 'Reference HFR' : 'Final HFR', `${stage.hfr.toFixed(2)} px`] as [string, string]] : []),
    ...(single && curve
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
      {stage.stage === 'focused' && run.hfr_limit_px != null && stage.hfr > run.hfr_limit_px &&
        <p className="notice notice-warning">HFR {stage.hfr.toFixed(2)} px · Limit {run.hfr_limit_px} px</p>}
      {run.reference && (
        <p className="muted">Verified · {run.reference.position} · {run.reference.temperature_c.toFixed(1)} °C{run.reference.filter && ` · ${run.reference.filter}`}</p>
      )}
      {run.backlash && <BacklashResults key={run.started_at_ms} run={run} />}
      {offset?.mode === 'measure' && (
        <p className="muted">
          {offset.reference} → {offset.filter} · Pair {offset.pair}/{offset.pairs}
          {!focusEnded(stage) && ` · ${offset.through}`}
        </p>
      )}
      {offset?.mode === 'apply' && (
        <p className="muted">Reference {offset.reference} · Offset {offset.steps} steps</p>
      )}
      {reason && !focusEnded(stage) && (
        <p className="muted">{reason.reason === 'requested' || offset ? 'Cancel to pause the run.' : 'Light pending. Cancel to use the previous focus.'}</p>
      )}
      {not_saved && (
        <p className="notice notice-error" role="status">
          Save incomplete. {not_saved}.
        </p>
      )}
      {single && run.points.length > 0 && <FocusChart run={run} />}
      <dl className="frame-facts">
        {facts.map(([name, value]) => (
          <div key={name}>
            <dt>{name}</dt>
            <dd>{value}</dd>
          </div>
        ))}
      </dl>
      {stage.stage === 'focused' && curve?.advice && <Suggestions advice={curve.advice} />}
      {folder && (
        <p className="muted focus-folder">
          Folder · {folder}
        </p>
      )}
      {single && run.points.length > 0 && <FocusTable run={run} />}
    </section>
  );
}

export default function FocusPage() {
  const { devices, autofocus, loaded } = useRig();
  const mayOperate = useMayOperate();
  const focusers = devices.filter((d) => d.class === 'focuser').map((d) => d.id);
  const cameras = devices.filter((d) => d.class === 'camera' && d.looks_through.some((id) => focusers.includes(id)));
  if (!cameras.length && !autofocus) {
    return <div className="workspace focus">
      <p className="empty">{loaded ? 'No camera with focuser' : 'Connecting…'}</p>
      {loaded && <FocusStorage />}
    </div>;
  }
  const running = autofocus && !focusEnded(autofocus.stage);
  return (
    <div className="workspace focus">
      {mayOperate && (running ? <Cancel /> : cameras.length > 0 && <StartForm cameras={cameras} />)}
      {autofocus ? <Report run={autofocus} /> : !mayOperate && <p className="empty">No focus data</p>}
      <FocusStorage />
    </div>
  );
}
