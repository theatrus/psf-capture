import { useState } from 'react';
import { Plus, Trash2 } from 'lucide-react';
import { startExposures } from '../api/client';
import CheckRun, { CheckSaved } from './CheckRun';
import CloudGuard from './CloudGuard';
import CoolingFields from './CoolingFields';
import { coolingDraft, coolingOf } from '../cooling';
import StepFlat from './StepFlat';
import { flatProblem } from '../flats';
import StepCamera from './StepCamera';
import { cameraProblem } from '../cameraModes';
import type { CameraState, CenterOn, DeviceSummary, ExposureRun, GuideSettings, ImageType } from '../api/types';
import FlipFields from './FlipFields';
import LimitFields from './LimitFields';
import { limitDraft, limitsOf, limitProblem } from '../limits';
import SequenceLibrary from './SequenceLibrary';
import { RunProgress } from './RunProgress';
import RunGuideFields from './RunGuideFields';
import TargetFields from './TargetFields';
import { flipDraft, flipOf, isTimed } from '../flip';
import { dms, duration, hms, nextStep, runEnded, runLeft, stepName, words } from '../format';
import { guideCameras, mountDitherOf, pulseMount, runGuideDraft, runGuidingOf } from '../guide';
import { reserved } from '../reservations';
import { useMayOperate, useRecoveryHold, useRig } from '../hooks/useRig';
import { useSend } from '../hooks/useSend';
import { stepDraft, stepOf, type StepDraft, useRunDraft } from '../hooks/useRunDraft';
import { filtersOf, panelBlock } from '../rig';
import { coverage, positionTime, targetDraft, targetOf } from '../target';

const TYPES: ImageType[] = ['light', 'dark', 'flat', 'bias'];

const whole = (n: number) => Number.isInteger(n) && n > 0;

function StartForm({
  sensor,
  camera,
  filters,
  last,
  target,
  timed,
  guiders,
  guided,
  busy,
}: {
  camera: string;
  sensor?: CameraState;
  busy: boolean;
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
  const recovering = useRecoveryHold();
  const { siteConfigured, devices, automationHold } = useRig();
  const [draft, update] = useRunDraft(camera, last, {
    steps: last?.request.steps.map((s, key) => stepDraft(key, s)) ?? [stepDraft(0)],
    rounds: String(last?.request.rounds ?? 1),
    center: !!last?.request.center_on,
    draftTarget: targetDraft(last?.request.center_on ?? target),
    draftFlip: flipDraft(last?.request.flip, last?.request.center_on ? undefined : timed),
    draftGuide: runGuideDraft(guiders, last?.request.guide, guided, last?.request.mount_dither),
    draftLimits: limitDraft(last?.request.limits),
    cooling: coolingDraft(last?.request.cooling),
    clouds: last?.request.cloud_guard,
  });
  const { steps, rounds, center, draftTarget, draftFlip, draftGuide } = draft;
  const { sending, error, send } = useSend();
  const guide = runGuidingOf(draftGuide);
  const taken = reserved(devices, camera, guide?.settings.camera);
  const pulse = pulseMount(devices, camera);
  const dither = mountDitherOf(draftGuide);
  const flip = center ? flipOf(draftFlip) : null;
  const change = (key: number, to: Partial<StepDraft>) =>
    update({ steps: steps.map((s) => (s.key === key ? { ...s, ...to } : s)) });
  const cooling = coolingOf(draft.cooling, sensor?.cooler ?? null);
  const limits = limitsOf(draft.draftLimits);
  const limitError = limitProblem(limits, siteConfigured, center);
  const request = {
    camera,
    steps: steps.map(stepOf),
    rounds: Number(rounds),
    center_on: center ? targetOf(draftTarget) : null,
    guide: guide ?? null,
    ...(dither && { mount_dither: dither }),
    flip: flip ?? null,
    ...(limits && { limits }),
    ...(cooling && { cooling }),
    ...(center && draft.clouds && { cloud_guard: true }),
  };
  const active = last && !runEnded(last.stage);
  const missing = new Set([
    ...steps.map(s => s.filter),
    center && draftTarget.filter,
  ].filter((f): f is string => !!f && !filters.includes(f)));
  if (request.cloud_guard && !siteConfigured) missing.add('Site');
  if (draftGuide.mount && !pulse) missing.add('Pulse guiding');
  if (center && target === undefined) missing.add('Mount');
  const train = devices.find(d => d.id === camera)?.looks_through;
  const panel = devices.find(d => d.class === 'cover_calibrator' && train?.includes(d.id));
  const maxLevel = panel?.state?.class === 'cover_calibrator' ? panel.state.max_brightness : null;
  const pathHint = panelBlock(devices, camera, request.steps[0]);
  const rotator = devices.some(d => d.class === 'rotator' && train?.includes(d.id));
  if (!rotator && (request.center_on?.angle || request.steps.some(s => s.auto_flat?.rotation != null))) missing.add('Rotator');
  if (center && flip && !timed) missing.add('Meridian time');
  if (draftGuide.guides && !guiders.some(g => g.id === draftGuide.guide.camera)) {
    missing.add(draftGuide.guide.camera || 'Guide camera');
  }
  const left = runLeft({ request, taken: request.steps.map(() => 0) });
  const problems = request.steps.map(s => cameraProblem(sensor, s.settings) ?? flatProblem(s, maxLevel));
  const badStep = problems.findIndex(Boolean);
  const automatic = request.steps.some(s => s.auto_flat);
  const complete =
    badStep === -1 && cooling !== null && !limitError &&
    missing.size === 0 &&
    flip !== undefined &&
    (!center || request.center_on !== null) &&
    guide !== undefined && dither !== undefined &&
    whole(request.rounds) &&
    left.frames <= 10_000 &&
    request.steps.every((s) => s.seconds > 0 && s.seconds <= 3600 && whole(s.count));
  return (
    <div className="controls run-form">
      <SequenceLibrary name={draft.name ?? ''} request={request} valid={complete}
        rename={name => update({ name })}
        load={({ name, request: r }) => update({
          name,
          steps: r.steps.map((s, key) => stepDraft(key, s)),
          rounds: String(r.rounds),
          center: !!r.center_on,
          draftTarget: targetDraft(r.center_on),
          draftFlip: flipDraft(r.flip),
          draftGuide: runGuideDraft(guiders, r.guide, guided, r.mount_dither),
          draftLimits: limitDraft(r.limits),
          cooling: coolingDraft(r.cooling),
          clouds: r.cloud_guard,
        })}
      />
      <form
        className="controls"
        aria-label={active ? "Edit draft" : "New run"}
        onSubmit={(event) => {
          event.preventDefault();
          if (!active && complete && !pathHint && !sending && !busy && !taken && !recovering && !automationHold) void send(() => startExposures(request));
        }}
      >
        <ol className="run-steps">
          {steps.map((step, index) => (
            <li key={step.key} aria-label={`Step ${index + 1}`}>
              <div className="step-heading">
                <span>Step {index + 1}</span>
                {steps.length > 1 && (
                  <button type="button" title={`Remove step ${index + 1}`}
                    onClick={() => update({ steps: steps.filter((s) => s.key !== step.key) })}>
                    <Trash2 size={15} aria-hidden="true" />
                    Remove
                  </button>
                )}
              </div>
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
                {step.type === 'flat' && step.flat ? 'Start (s)' : 'Seconds'}
                <input
                  type="number"
                  inputMode="decimal"
                  step="any"
                  max={3600}
                  value={step.seconds}
                  onChange={(e) => change(step.key, { seconds: e.target.value })}
                />
              </label>
              <label>
                Frames
                <input
                  type="number"
                  inputMode="numeric"
                  min={1}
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
              {step.type === 'flat' && <StepFlat step={step} change={edit => change(step.key, edit)} rotator={rotator} maxLevel={maxLevel} />}
              <StepCamera camera={sensor} settings={step.settings} change={settings => change(step.key, { settings })} />
            </li>
          ))}
        </ol>
        <div className="row step-tools">
          <button
            type="button"
            disabled={steps.length >= 50}
            onClick={() => {
              const key = Math.max(...steps.map((s) => s.key)) + 1;
              update({ steps: [...steps, { ...steps[steps.length - 1], key }] });
            }}
          >
            <Plus size={16} aria-hidden="true" />
            Add step
          </button>
          <label>
            Rounds
            <input type="number" inputMode="numeric" min={1} value={rounds} onChange={(e) => update({ rounds: e.target.value })} />
          </label>
        </div>
        {(target !== undefined || center) && (
          <label className="check">
            <input type="checkbox" checked={center} onChange={(e) => update({ center: e.target.checked, draftGuide: { ...draftGuide, followTarget: false } })} />
            Centre target
          </label>
        )}
        {center && (
          <div className="run-target">
            <TargetFields draft={draftTarget} filters={filters} onChange={next => update({
              draftTarget: next,
              ...(next.moving?.motion.table !== draftTarget.moving?.motion.table
                ? { draftGuide: { ...draftGuide, followTarget: false } } : {}),
            })} />
            {(timed || draftFlip.flips) && <FlipFields draft={draftFlip} onChange={(draftFlip) => update({ draftFlip })} />}
          </div>
        )}
        <RunGuideFields draft={draftGuide} moving={center && !!draftTarget.moving} cameras={guiders} pulse={pulse} onChange={(draftGuide) => update({ draftGuide })} />
        {center && <CloudGuard enabled={draft.clouds} onChange={clouds => update({ clouds })} />}
        <CoolingFields camera={sensor} draft={draft.cooling} onChange={cooling => update({ cooling })} />
        <LimitFields draft={draft.draftLimits} site={siteConfigured} center={center}
          onChange={draftLimits => update({ draftLimits })} />
        {limitError && <p className="command-error" role="alert">{limitError}</p>}
        <div className="run-total">
          <div>
            {complete && (
              <strong>{left.frames} {left.frames === 1 ? 'frame' : 'frames'} · {automatic ? 'Auto exposure' : `${duration(left.seconds)} exposure`}</strong>
            )}
            {missing.size > 0 ? (
              <p role="alert" className="command-error">Missing · {[...missing].join(', ')}</p>
            ) : badStep !== -1 ? (
              <p className="command-error">Step {badStep + 1} · {problems[badStep]}</p>
            ) : left.frames > 10_000 ? (
              <p className="command-error">10,000 frames max</p>
            ) : request.steps.some((s) => s.seconds > 3600) ? (
              <p className="command-error">3,600 s max</p>
            ) : pathHint ? <p className="attention">Manual · {pathHint}</p> : <p className="muted">Auto-save on</p>}
          </div>
          {!active && <div className="row run-start">
            <CheckRun request={request} disabled={sending || !complete} />
            <button type="submit" className="primary" disabled={sending || !complete || !!pathHint || busy || taken || recovering || !!automationHold}>Start run</button>
          </div>}
        </div>
        {error && (
          <p className="command-error" role="alert">
            {error}
          </p>
        )}
      </form>
    </div>
  );
}

function Progress({ run }: { run: ExposureRun }) {
  const { request, taken } = run;
  const { center_on: on, guide, flip } = request;
  const next = runEnded(run.stage) ? null : nextStep(run);
  return (
    <>
      {runEnded(run.stage) && <RunProgress run={run} />}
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
        {request.mount_dither && (
          <div><dt>Mount dither</dt>
            <dd>Every {request.mount_dither.every} · {request.mount_dither.radius_ms} ms{request.mount_dither.ra_only && ' RA'} · {request.mount_dither.settle_seconds} s settle</dd>
          </div>
        )}
        {guide?.dither && (
          <div>
            <dt>Dither</dt>
            <dd>Every {guide.dither.every === 1 ? 'light' : `${guide.dither.every} lights`}</dd>
          </div>
        )}
        {on?.motion && <div><dt>Position</dt><dd>{positionTime(on.motion)}<br />Valid {coverage(on.motion)}</dd></div>}
        {on && <div><dt>Target</dt><dd>{on.name ?? `${hms(on.ra_hours)}, ${dms(on.dec_degrees)}`}</dd></div>}
        {on?.angle && <div><dt>Sky angle</dt><dd>{on.angle.degrees}° ± {on.angle.tolerance}°</dd></div>}
        {flip && <div><dt>Flip</dt><dd>{Number(flip.at_minutes.toFixed(1))} min past meridian</dd></div>}
      </dl>
    </>
  );
}

function DraftPanel({ active, children }: { active: boolean; children: React.ReactNode }) {
  const [open, setOpen] = useState(false);
  if (!active) return children;
  return (
    <details className="library" onToggle={event => setOpen(event.currentTarget.open)}>
      <summary>Edit draft</summary>
      {open && children}
    </details>
  );
}

export default function Sequence({ camera, run, busy }: {
  camera: DeviceSummary;
  run?: ExposureRun;
  busy: boolean;
}) {
  const { devices, centering, guiding } = useRig();
  const mayOperate = useMayOperate();
  const mount = devices.find((d) => d.class === 'mount' && camera.looks_through.includes(d.id));
  const ended = !run || runEnded(run.stage);
  return (
    <div className="sequence">
      {run && (
        <section className="report" aria-label={ended ? 'Last run' : 'Queue'}>
          {ended && <h3>Last run</h3>}
          <Progress run={run} />
        </section>
      )}
      {mayOperate && (
        <DraftPanel key={run?.started_at_ms} active={!ended}>
          <StartForm
            sensor={camera.state?.class === 'camera' ? camera.state : undefined}
            camera={camera.id}
            filters={filtersOf(devices, camera.id)}
            last={run}
            target={mount ? (centering?.request.on ?? null) : undefined}
            timed={isTimed(mount)}
            guiders={mount ? guideCameras(devices).filter((c) => c.id !== camera.id) : []}
            guided={guiding?.request.settings}
            busy={busy}
          />
        </DraftPanel>
      )}
      {ended && !mayOperate && <CheckSaved camera={camera.id} />}
    </div>
  );
}
