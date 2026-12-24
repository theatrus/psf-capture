import { useState } from 'react';
import { useNavigate, useParams } from 'react-router-dom';
import { endExposures, pauseExposures, resumeExposures, startExposures } from '../api/client';
import type { CenterOn, DeviceSummary, ExposureRun, ExposureStep, GuideSettings, ImageType, MeridianFlip, RunGuiding } from '../api/types';
import GuideFields from '../components/GuideFields';
import TargetFields from '../components/TargetFields';
import { centeringEnded, centeringStage, dms, duration, guideEnded, guideStage, hms, nextStep, runEnded, runLeft, runStage, runTaken, stepName, words } from '../format';
import { guideCameras, guideDraft, settingsOf } from '../guide';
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
  const [flips, setFlips] = useState(last?.request.center_on ? !!last.request.flip : timed);
  const [flipAt, setFlipAt] = useState(String(last?.request.flip?.at_minutes ?? 5));
  const [trackUntil, setTrackUntil] = useState(String(last?.request.flip?.track_until_minutes ?? ''));
  const [guides, setGuides] = useState(!!last?.request.guide);
  const [draftGuide, setDraftGuide] = useState(() => guideDraft(guiders, last?.request.guide?.settings ?? guided));
  const { dither: before } = last?.request.guide ?? {};
  const [dithers, setDithers] = useState(before !== null);
  const [every, setEvery] = useState(String(before?.every ?? 1));
  const [pixels, setPixels] = useState(String(before?.pixels ?? 5));
  const { sending, error, send } = useSend();
  const settings = guides ? settingsOf(draftGuide) : null;
  const guide: RunGuiding | null = settings && {
    settings,
    dither: dithers ? { every: Number(every), pixels: Number(pixels) } : null,
  };
  const flip: MeridianFlip | null =
    center && flips
      ? { at_minutes: Number(flipAt || NaN), track_until_minutes: trackUntil.trim() ? Number(trackUntil) : null }
      : null;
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
    guide,
    flip,
  };
  const complete =
    (!flip || (flip.at_minutes >= 0 && (flip.track_until_minutes ?? flip.at_minutes) <= flip.at_minutes)) &&
    (!center || request.center_on !== null) &&
    (!guides || (guide !== null && (!guide.dither || (whole(guide.dither.every) && guide.dither.pixels > 0)))) &&
    whole(request.rounds) &&
    request.steps.every((s) => s.seconds > 0 && whole(s.count));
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
      {(target !== undefined || center) && (
        <label className="check">
          <input type="checkbox" checked={center} onChange={(e) => setCenter(e.target.checked)} />
          Centre on a target first
        </label>
      )}
      {center && (
        <div className="run-target">
          <TargetFields draft={draftTarget} filters={filters} onChange={setDraftTarget} />
          {(timed || flips) && (
            <label className="check">
              <input type="checkbox" checked={flips} onChange={(e) => setFlips(e.target.checked)} />
              Flip the mount after the meridian
            </label>
          )}
          {flips && (
            <div className="row">
              <label>
                Flip, min past it
                <input
                  type="number"
                  inputMode="decimal"
                  step="any"
                  value={flipAt}
                  onChange={(e) => setFlipAt(e.target.value)}
                />
              </label>
              <label>
                Track until, min past it
                <input
                  type="number"
                  step="any"
                  placeholder="The flip"
                  value={trackUntil}
                  onChange={(e) => setTrackUntil(e.target.value)}
                />
              </label>
            </div>
          )}
        </div>
      )}
      {(guiders.length > 0 || guides) && (
        <label className="check">
          <input type="checkbox" checked={guides} onChange={(e) => setGuides(e.target.checked)} />
          Guide the lights
        </label>
      )}
      {guides && (
        <div className="run-target controls">
          <GuideFields draft={draftGuide} cameras={guiders} onChange={setDraftGuide} />
          <label className="check">
            <input type="checkbox" checked={dithers} onChange={(e) => setDithers(e.target.checked)} />
            Dither between lights
          </label>
          {dithers && (
            <div className="row">
              <label>
                After every, lights
                <input type="number" inputMode="numeric" value={every} onChange={(e) => setEvery(e.target.value)} />
              </label>
              <label>
                Up to, guide px
                <input
                  type="number"
                  inputMode="decimal"
                  step="any"
                  value={pixels}
                  onChange={(e) => setPixels(e.target.value)}
                />
              </label>
            </div>
          )}
        </div>
      )}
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
  const on = { running: null, awaiting_flip: null, paused: 'Resume', retrying: 'Try now', pausing: 'Keep going', ending: 'Keep going' };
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
        {guide && `, guided by ${guide.settings.camera}`}
        {guide?.dither &&
          `, dithered after every ${guide.dither.every === 1 ? 'light' : `${guide.dither.every} lights`}`}
        {on && `, on ${on.name ?? `${hms(on.ra_hours)}, ${dms(on.dec_degrees)}`}`}
        {flip && `, flipped ${Number(flip.at_minutes.toFixed(1))} min past the meridian`}
      </p>
    </>
  );
}

export default function RunsPage() {
  const { devices, exposureRuns, centering, guiding, loaded } = useRig();
  const mayOperate = useMayOperate();
  const { camera: chosen } = useParams();
  const navigate = useNavigate();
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
    return <p className="empty">{loaded ? 'The rig has no camera.' : 'Waiting for the daemon.'}</p>;
  }
  const run = camera && runOf(camera.id);
  const mount = devices.find((d) => d.class === 'mount' && camera?.looks_through.includes(d.id));
  const mounted = mount !== undefined;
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
        <StartForm
          key={`${camera.id} ${run?.started_at_ms}`}
          camera={camera.id}
          filters={filtersOf(devices, camera.id)}
          last={run}
          target={mounted ? (centering?.request.on ?? null) : undefined}
          timed={mount?.state?.class === 'mount' && mount.state.sidereal_zero_ms !== null}
          guiders={mounted ? guideCameras(devices).filter((c) => c.id !== camera.id) : []}
          guided={guiding?.request.settings}
        />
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
