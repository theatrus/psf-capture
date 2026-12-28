import { useState } from 'react';
import { Plus, Trash2 } from 'lucide-react';
import { useParams } from 'react-router-dom';
import { endExposures, pauseExposures, resumeExposures, startExposures } from '../api/client';
import type { CenterOn, DeviceSummary, ExposureRun, ExposureStep, GuideSettings, ImageType } from '../api/types';
import CameraPicker from '../components/CameraPicker';
import FlipFields from '../components/FlipFields';
import RunGuideFields from '../components/RunGuideFields';
import TargetFields from '../components/TargetFields';
import { flipDraft, flipOf, isTimed } from '../flip';
import { centeringEnded, centeringStage, dms, duration, guideEnded, guideStage, hms, nextStep, runEnded, runLeft, runStage, runTaken, stepName, words } from '../format';
import { guideCameras, runGuideDraft, runGuidingOf } from '../guide';
import { useMayOperate, useRig } from '../hooks/useRig';
import { useSend } from '../hooks/useSend';
import { filtersOf, mostEquipped } from '../rig';
import { targetDraft, targetOf } from '../target';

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

function StartForm({
  camera,
  filters,
  last,
  target,
  timed,
  guiders,
  guided,
}: {
  camera: string;
  filters: string[];
  last: ExposureRun | undefined;
  /** What was centred last. Undefined if the camera has no mount. */
  target: CenterOn | null | undefined;
  /** Whether it is known when the mount's targets cross the meridian. */
  timed: boolean;
  /** The cameras that could guide it. */
  guiders: DeviceSummary[];
  /** How the mount was guided last. */
  guided: GuideSettings | undefined;
}) {
  // the last run's steps, since the next is often much like it
  const [steps, setSteps] = useState(() => last?.request.steps.map((s, key) => draft(key, s)) ?? [draft(0)]);
  const [rounds, setRounds] = useState(String(last?.request.rounds ?? 1));
  const [center, setCenter] = useState(!!last?.request.center_on);
  const [draftTarget, setDraftTarget] = useState(() => targetDraft(last?.request.center_on ?? target));
  // whoever has not chosen gets it, or the mount tracks into its limit
  const [draftFlip, setDraftFlip] = useState(() =>
    flipDraft(last?.request.flip, last?.request.center_on ? undefined : timed),
  );
  const [draftGuide, setDraftGuide] = useState(() => runGuideDraft(guiders, last?.request.guide, guided));
  const { sending, error, send } = useSend();
  const guide = runGuidingOf(draftGuide);
  const flip = center ? flipOf(draftFlip) : null;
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
    center_on: center ? targetOf(draftTarget) : null,
    guide: guide ?? null,
    flip: flip ?? null,
  };
  const complete =
    flip !== undefined &&
    (!center || request.center_on !== null) &&
    guide !== undefined &&
    whole(request.rounds) &&
    request.steps.every((s) => s.seconds > 0 && whole(s.count));
  const left = runLeft({ request, taken: request.steps.map(() => 0) });
  return (
    <form
      className="panel controls run-form"
      aria-label="New run"
      onSubmit={(event) => {
        event.preventDefault();
        void send(() => startExposures(request));
      }}
    >
      <h3>New run</h3>
      {(target !== undefined || center) && (
        <label className="check">
          <input type="checkbox" checked={center} onChange={(e) => setCenter(e.target.checked)} />
          Centre target
        </label>
      )}
      {center && (
        <div className="run-target">
          <TargetFields draft={draftTarget} filters={filters} onChange={setDraftTarget} />
          {(timed || draftFlip.flips) && <FlipFields draft={draftFlip} onChange={setDraftFlip} />}
        </div>
      )}
      {(guiders.length > 0 || draftGuide.guides) && (
        <RunGuideFields draft={draftGuide} cameras={guiders} onChange={setDraftGuide} />
      )}
      <ol className="run-steps">
        {steps.map((step, index) => (
          <li key={step.key} aria-label={`Step ${index + 1}`}>
            <span className="step-index">{index + 1}</span>
            {(filters.length > 0 || step.filter) && (
              <label>
                Filter
                <select value={step.filter} onChange={(e) => change(step.key, { filter: e.target.value })}>
                  <option value="">Current</option>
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
                <Trash2 size={16} aria-hidden="true" />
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
          <Plus size={16} aria-hidden="true" />
          Add step
        </button>
        <label>
          Rounds
          <input type="number" inputMode="numeric" value={rounds} onChange={(e) => setRounds(e.target.value)} />
        </label>
      </div>
      <div className="run-total">
        <div>
          {complete && (
            <strong>{left.frames} {left.frames === 1 ? 'frame' : 'frames'} · {duration(left.seconds)} exposure</strong>
          )}
          <p className="muted">Auto-save on · Runs in background</p>
        </div>
        <button type="submit" className="primary" disabled={sending || !complete}>
          Start run
        </button>
      </div>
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
  const on = { running: null, awaiting_flip: null, paused: 'Resume', retrying: 'Retry', pausing: 'Continue', ending: 'Continue' };
  const resume = stage in on ? on[stage as keyof typeof on] : null;
  const works = ['running', 'retrying', 'awaiting_flip'].includes(stage);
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
        {works && (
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
        <p className="muted">Pause and End run finish this frame. Stop aborts it and pauses the run.</p>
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
  const { centering, guiding } = useRig();
  const { request, taken } = run;
  const { center_on: on, guide, flip } = request;
  const ended = runEnded(run.stage);
  const total = request.rounds * request.steps.reduce((sum, s) => sum + s.count, 0);
  const { text, tone } = runStage(run.stage);
  const next = ended ? null : nextStep(run);
  const left = runLeft(run);
  // autofocus before a light, or whoever else has the camera
  const waits = run.stage.stage === 'running' && camera.held_by;
  const centres = waits && on && centering?.request.camera === camera.id && !centeringEnded(centering.stage);
  // between two lights, until the guiding is steady
  const steadies =
    run.stage.stage === 'running' &&
    !camera.running &&
    guide?.settings.camera === guiding?.request.settings.camera &&
    guiding &&
    guiding.stage.stage !== 'guiding' &&
    !guideEnded(guiding.stage);
  return (
    <>
      <p className={`notice ${tone ? `notice-${tone}` : 'focus-stage'}`} role="status">
        {centres ? centeringStage(centering.stage).text : waits ? `Waiting for ${camera.held_by}` : steadies ? guideStage(guiding.stage).text : text}
      </p>
      <div className="run-progress">
        <progress aria-label="Frames taken" max={total} value={runTaken(run)} />
        <span>
          {runTaken(run)} of {total}
          {!ended && ` · ${duration(left.seconds)} exposure left`}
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
      <dl className="frame-facts">
        <div><dt>Started</dt><dd>{new Date(run.started_at_ms).toLocaleString()}</dd></div>
        {request.rounds > 1 && <div><dt>Rounds</dt><dd>{request.rounds}</dd></div>}
        {guide && <div><dt>Guide camera</dt><dd>{guide.settings.camera}</dd></div>}
        {guide?.dither && (
          <div>
            <dt>Dither</dt>
            <dd>Every {guide.dither.every === 1 ? 'light' : `${guide.dither.every} lights`}</dd>
          </div>
        )}
        {on && <div><dt>Target</dt><dd>{on.name ?? `${hms(on.ra_hours)}, ${dms(on.dec_degrees)}`}</dd></div>}
        {flip && <div><dt>Flip</dt><dd>{Number(flip.at_minutes.toFixed(1))} min past meridian</dd></div>}
      </dl>
    </>
  );
}

export default function RunsPage() {
  const { devices, exposureRuns, centering, guiding, loaded } = useRig();
  const mayOperate = useMayOperate();
  const { camera: chosen } = useParams();
  const cameras = devices.filter((d) => d.class === 'camera');
  const runOf = (id: string) => exposureRuns.find((r) => r.request.camera === id);
  // the one at work, or the main one, unless the address names one
  const camera = chosen
    ? cameras.find((c) => c.id === chosen)
    : (cameras.find((c) => {
        const run = runOf(c.id);
        return run && !runEnded(run.stage);
      }) ?? mostEquipped(cameras));
  if (!cameras.length) {
    return <p className="empty">{loaded ? 'No camera' : 'Connecting…'}</p>;
  }
  const run = camera && runOf(camera.id);
  const mount = devices.find((d) => d.class === 'mount' && camera?.looks_through.includes(d.id));
  const mounted = mount !== undefined;
  const ended = !run || runEnded(run.stage);
  return (
    <div className="workspace runs">
      <div className="image-tools">
        <CameraPicker cameras={cameras} selected={camera} page="runs" />
      </div>
      {camera && ended && mayOperate && (
        <StartForm
          key={`${camera.id} ${run?.started_at_ms}`}
          camera={camera.id}
          filters={filtersOf(devices, camera.id)}
          last={run}
          target={mounted ? (centering?.request.on ?? null) : undefined}
          timed={isTimed(mount)}
          guiders={mounted ? guideCameras(devices).filter((c) => c.id !== camera.id) : []}
          guided={guiding?.request.settings}
        />
      )}
      {camera && run ? (
        <section className="report panel" aria-label={ended ? 'Last run' : 'Active run'}>
          <h3>{ended ? 'Last run' : 'Active run'}</h3>
          <Progress run={run} camera={camera} />
          {!ended && mayOperate && <Controls run={run} />}
        </section>
      ) : (
        camera && !mayOperate && <p className="empty">No runs</p>
      )}
    </div>
  );
}
