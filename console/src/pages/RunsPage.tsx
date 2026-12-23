import { useState } from 'react';
import { useNavigate, useParams } from 'react-router-dom';
import { endExposures, pauseExposures, resumeExposures, startExposures } from '../api/client';
import type { DeviceSummary, ExposureRun, ExposureStep, ImageType } from '../api/types';
import { duration, nextStep, runEnded, runLeft, runStage, runTaken, stepName, words } from '../format';
import { useMayOperate, useRig } from '../hooks/useRig';
import { useSend } from '../hooks/useSend';

const TYPES: ImageType[] = ['light', 'dark', 'flat', 'bias'];

/** A step as it is typed. The key keeps a row's fields its own when one
 *  above it goes. */
interface Draft {
  key: number;
  filter: string;
  seconds: string;
  type: ImageType;
  count: string;
}

const draft = (key: number, step?: ExposureStep): Draft => ({
  key,
  filter: step?.filter ?? '',
  seconds: String(step?.seconds ?? 60),
  type: step?.image_type ?? 'light',
  count: String(step?.count ?? 10),
});

const whole = (n: number) => Number.isInteger(n) && n > 0;

function StartForm({ camera, filters, last }: { camera: string; filters: string[]; last: ExposureRun | undefined }) {
  // the last run's steps, since the next is often much like it
  const [steps, setSteps] = useState(() => last?.request.steps.map((s, key) => draft(key, s)) ?? [draft(0)]);
  const [rounds, setRounds] = useState(String(last?.request.rounds ?? 1));
  const { sending, error, send } = useSend();
  const change = (key: number, to: Partial<Draft>) =>
    setSteps((all) => all.map((s) => (s.key === key ? { ...s, ...to } : s)));
  const request = {
    camera,
    steps: steps.map((s) => ({
      filter: s.filter || null,
      seconds: Number(s.seconds),
      image_type: s.type,
      count: Number(s.count),
    })),
    rounds: Number(rounds),
  };
  const complete = whole(request.rounds) && request.steps.every((s) => s.seconds > 0 && whole(s.count));
  const left = runLeft({ request, taken: request.steps.map(() => 0) });
  return (
    <form
      className="controls"
      aria-label="New run"
      onSubmit={(event) => {
        event.preventDefault();
        void send(() => startExposures(request));
      }}
    >
      <ol className="run-steps">
        {steps.map((step, index) => (
          <li key={step.key} className="row" aria-label={`Step ${index + 1}`}>
            {(filters.length > 0 || step.filter) && (
              <label>
                Filter
                <select value={step.filter} onChange={(e) => change(step.key, { filter: e.target.value })}>
                  <option value="">As it is</option>
                  {/* one the wheel no longer has stays in sight; the daemon refuses it */}
                  {[...new Set([...filters, ...(step.filter ? [step.filter] : [])])].map((name) => (
                    <option key={name} value={name}>
                      {name}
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
                value={step.seconds}
                onChange={(e) => change(step.key, { seconds: e.target.value })}
              />
            </label>
            <label>
              Frames
              <input
                type="number"
                inputMode="numeric"
                value={step.count}
                onChange={(e) => change(step.key, { count: e.target.value })}
              />
            </label>
            <label>
              Type
              <select value={step.type} onChange={(e) => change(step.key, { type: e.target.value as ImageType })}>
                {TYPES.map((t) => (
                  <option key={t} value={t}>
                    {words(t)}
                  </option>
                ))}
              </select>
            </label>
            {steps.length > 1 && (
              <button type="button" onClick={() => setSteps((all) => all.filter((s) => s.key !== step.key))}>
                Remove
              </button>
            )}
          </li>
        ))}
      </ol>
      <div className="row">
        <button
          type="button"
          onClick={() =>
            setSteps((all) => {
              const like = all[all.length - 1];
              return [...all, { ...like, key: Math.max(...all.map((s) => s.key)) + 1 }];
            })
          }
        >
          Add a step
        </button>
        <label>
          Rounds
          <input type="number" inputMode="numeric" value={rounds} onChange={(e) => setRounds(e.target.value)} />
        </label>
        <button type="submit" className="primary" disabled={sending || !complete}>
          Start
        </button>
      </div>
      <p className="muted">
        {complete && `${left.frames} ${left.frames === 1 ? 'frame' : 'frames'}, ${duration(left.seconds)} of exposure. `}
        A round goes through every step once. Every frame is saved, and the run goes on when this page is closed.
      </p>
      {error && (
        <p className="command-error" role="alert">
          {error}
        </p>
      )}
    </form>
  );
}

function Controls({ run }: { run: ExposureRun }) {
  const { sending, error, send } = useSend();
  const { camera } = run.request;
  const { stage } = run.stage;
  const on = { running: null, paused: 'Resume', retrying: 'Try now', pausing: 'Keep going', ending: 'Keep going' };
  const resume = stage in on ? on[stage as keyof typeof on] : null;
  return (
    <div className="controls">
      <div className="row">
        {resume && (
          <button
            type="button"
            className={stage === 'paused' ? 'primary' : undefined}
            disabled={sending}
            onClick={() => void send(() => resumeExposures(camera))}
          >
            {resume}
          </button>
        )}
        {(stage === 'running' || stage === 'retrying') && (
          <button type="button" disabled={sending} onClick={() => void send(() => pauseExposures(camera))}>
            Pause
          </button>
        )}
        {stage !== 'ending' && (
          <button type="button" disabled={sending} onClick={() => void send(() => endExposures(camera))}>
            End run
          </button>
        )}
      </div>
      {stage === 'running' && (
        <p className="muted">Pause and End run let the frame under way finish. Stop ends it at once, and pauses the run.</p>
      )}
      {error && (
        <p className="command-error" role="alert">
          {error}
        </p>
      )}
    </div>
  );
}

function Progress({ run, camera }: { run: ExposureRun; camera: DeviceSummary }) {
  const { request, taken } = run;
  const ended = runEnded(run.stage);
  const total = request.rounds * request.steps.reduce((sum, s) => sum + s.count, 0);
  const { text, tone } = runStage(run.stage);
  const next = ended ? null : nextStep(run);
  const left = runLeft(run);
  // autofocus before a light, or whoever else has the camera
  const waits = run.stage.stage === 'running' && camera.held_by;
  return (
    <>
      <p className={`notice ${tone ? `notice-${tone}` : 'focus-stage'}`} role="status">
        {waits ? `Waiting for ${camera.held_by}` : text}
      </p>
      <div className="run-progress">
        <progress aria-label="Frames taken" max={total} value={runTaken(run)} />
        <span>
          {runTaken(run)} of {total}
          {!ended && `, ${duration(left.seconds)} of exposure left`}
        </span>
      </div>
      <table className="run-table">
        <thead>
          <tr>
            <th scope="col">Step</th>
            <th scope="col">Taken</th>
          </tr>
        </thead>
        <tbody>
          {request.steps.map((step, index) => (
            <tr key={index} aria-current={index === next ? 'step' : undefined}>
              <td>{stepName(step)}</td>
              <td>
                {taken[index]} of {step.count * request.rounds}
              </td>
            </tr>
          ))}
        </tbody>
      </table>
      <p className="muted">
        Started {new Date(run.started_at_ms).toLocaleString()}
        {request.rounds > 1 && `, ${request.rounds} rounds`}
      </p>
    </>
  );
}

export default function RunsPage() {
  const { devices, exposureRuns, loaded } = useRig();
  const mayOperate = useMayOperate();
  const { camera: chosen } = useParams();
  const navigate = useNavigate();
  const cameras = devices.filter((d) => d.class === 'camera');
  const runOf = (id: string) => exposureRuns.find((r) => r.request.camera === id);
  // the one at work, or the one with the most equipment before it, which is
  // not the guide camera; unless the address names one
  const camera = chosen
    ? cameras.find((c) => c.id === chosen)
    : (cameras.find((c) => {
        const run = runOf(c.id);
        return run && !runEnded(run.stage);
      }) ??
      [...cameras].sort((a, b) => b.looks_through.length - a.looks_through.length)[0]);
  if (!cameras.length) {
    return <p className="empty">{loaded ? 'The rig has no camera.' : 'Waiting for the daemon.'}</p>;
  }
  const run = camera && runOf(camera.id);
  const wheel = devices.find((d) => d.class === 'filter_wheel' && camera?.looks_through.includes(d.id));
  const filters = wheel?.state?.class === 'filter_wheel' ? wheel.state.slots : [];
  const ended = !run || runEnded(run.stage);
  return (
    <div className="focus-page">
      {(cameras.length > 1 || !camera) && (
        <div className="image-tools">
          <select
            aria-label="Camera"
            value={camera?.id ?? ''}
            onChange={(event) => navigate(`/runs/${encodeURIComponent(event.target.value)}`)}
          >
            {!camera && <option value="">No camera {chosen}</option>}
            {cameras.map((c) => (
              <option key={c.id} value={c.id}>
                {c.name}
              </option>
            ))}
          </select>
        </div>
      )}
      {camera && ended && mayOperate && (
        <StartForm key={`${camera.id} ${run?.started_at_ms}`} camera={camera.id} filters={filters} last={run} />
      )}
      {camera && run ? (
        <section className="focus-run" aria-label={ended ? 'Last run' : 'Run under way'}>
          <Progress run={run} camera={camera} />
          {!ended && mayOperate && <Controls run={run} />}
        </section>
      ) : (
        !mayOperate && <p className="empty">No run yet.</p>
      )}
    </div>
  );
}
