import type { RigState } from './api/rig';
import type { DeviceSummary, ExposureRun, ExposureStep, PlanRun } from './api/types';
import {
  centeringEnded, centeringStage, commandText, focusEnded, focusStage, guideEnded, guideStage,
  nextStep, polarActive, runEnded, runStage, runTaken, stepName, words,
} from './format';
import { planEnded, planStage } from './plan';

export type RunState = {
  now: string;
  next: string | null;
  tone?: 'good' | 'warning' | 'error';
};

export function hasFailedSave(run: ExposureRun, camera?: DeviceSummary) {
  const frame = camera?.state?.class === 'camera' && camera.state.last_frame;
  return !!frame && frame.retry_save != null && frame.run_frame?.[0] === run.started_at_ms
    && frame.run_frame[1] === runTaken(run) + 1;
}

export function hasNextLight(run: ExposureRun, camera: DeviceSummary) {
  if (runEnded(run.stage) || run.stage.stage === 'ending') return false;
  const { steps, rounds } = run.request;
  const lights = steps.reduce((sum, step, i) =>
    step.image_type === 'light' ? sum + step.count * rounds - run.taken[i] : sum, 0);
  const exposing = run.stage.stage !== 'paused' && !camera.held_by &&
    camera.running?.command === 'expose' && camera.running.image_type === 'light';
  return lights > (exposing ? 1 : 0);
}

function describe(run: ExposureRun, step: ExposureStep, number: number, inFlight?: ExposureStep) {
  const label = `#${number} · ${stepName(step)}`;
  if (step.image_type !== 'light') return label;
  const interval = run.request.mount_dither?.every ?? run.request.guide?.dither?.every;
  const lights = (run.lights_since_dither ?? 0) + (inFlight?.image_type === 'light' ? 1 : 0);
  const muted = run.policy_holds?.some(h => h.policy === 'dither');
  const due = !muted && interval && lights >= interval && run.stage.stage !== 'dithering';
  const action = run.action_next;
  return [action && action !== 'dither' && words(action), (due || action === 'dither') && 'Dither',
    run.focus_next && 'Autofocus', label].filter(Boolean).join(' → ');
}

/** The step after the current exposure, including across a round boundary. */
export function followingStep(run: ExposureRun): string {
  const i = nextStep(run);
  if (i === null) return 'Finish run';
  const taken = run.taken.map((n, index) => index === i ? n + 1 : n);
  const following = nextStep({ ...run, taken });
  if (following === null) return 'Finish run';
  return run.single ? 'Manual' : describe(run, run.request.steps[following], runTaken(run) + 2, run.request.steps[i]);
}

/** The scheduler picks its next goal after the frame. Never predict a target. */
function planState(run: PlanRun): RunState {
  const { stage, frame } = run;
  const { text, tone } = planStage(stage);
  const name = frame && `${frame.target} · ${frame.filter} · ${frame.seconds} s`;
  const exposing = stage.stage === 'working' && stage.step === 'exposing';
  const before = [run.action_next && words(run.action_next.action), run.focus_next && 'Autofocus'].filter(Boolean);
  const next = stage.stage === 'stopping' || stage.stage === 'finishing' ? 'End plan'
    : stage.stage === 'pausing' ? 'Manual'
    : before.length ? [...before, 'Next light'].join(' → ')
    : !exposing && name ? name : 'Check plan';
  return { now: exposing && name ? `Exposing · ${name}` : text, next, tone };
}

export function runState(rig: RigState, camera: DeviceSummary, run?: ExposureRun): RunState {
  const { director, centering, autofocus, guiding, polar } = rig;
  if (polar?.request.camera === camera.id && polarActive(polar)) {
    const s = polar.stage;
    if (s.stage === 'slewing') return { now: 'Polar alignment', next: `Solve ${s.point}/3` };
    if (s.stage === 'solving') return { now: `Solve ${s.point}/3`, next: s.point < 3 ? 'Slew' : 'Adjust mount' };
    return { now: 'Adjust mount', next: 'Check error' };
  }
  const { running, held_by } = camera;
  const plan = director?.camera === camera.id && director.run;
  if (plan && !planEnded(plan.stage)) {
    const state = planState(plan);
    if (autofocus?.request.camera === camera.id && !focusEnded(autofocus.stage)) {
      return { ...state, now: `${autofocus.backlash ? 'Backlash' : 'Autofocus'} · ${focusStage(autofocus.stage).text}` };
    }
    if (plan.stage.stage === 'paused' && running) return { ...state, now: commandText(running) };
    return state;
  }
  const automatic = run && !runEnded(run.stage);
  const starting = automatic && run.stage.stage === 'running';
  const manually = !automatic || run.stage.stage === 'paused';
  const upcoming = automatic ? nextStep(run) : null;
  const step = run && upcoming !== null ? run.request.steps[upcoming] : null;
  const next = step && run ? describe(run, step, runTaken(run) + 1) : 'Finish run';
  const focusing = autofocus?.request.camera === camera.id && !focusEnded(autofocus.stage);

  if (automatic && hasFailedSave(run, camera)) {
    if (running?.command === 'retry_save') {
      return { now: 'Saving', next: manually ? 'Manual' : followingStep(run) };
    }
    if (run.stage.stage === 'retrying') {
      return { now: 'Save failed', next: 'Retry · ' + new Date(run.stage.at_ms).toLocaleTimeString(), tone: 'warning' };
    }
    if (run.stage.stage === 'paused' && !running && !held_by && !focusing) {
      const reason = run.stage.reason;
      const now = reason && !reason.startsWith('Save failed') ? `Paused. ${reason}` : 'Paused';
      return { now, next: 'Retry save', tone: 'warning' };
    }
  }

  if (automatic && !starting && !manually) {
    const { text, tone } = runStage(run.stage);
    const stage = run.stage.stage;
    if (run.stage.stage === 'finding_flat') {
      return { now: text, next: run.stage.previous_adu == null ? next : 'Check signal' };
    }
    if (stage === 'ending') return { now: focusing ? 'Ending after focus' : text, next: 'End run' };
    if (stage === 'pausing') return { now: focusing ? 'Pausing after focus' : text, next: 'Manual' };
    return { now: text, next, tone };
  }
  const after = automatic ? next : 'Ready';
  if (centering?.request.camera === camera.id && !centeringEnded(centering.stage)) {
    return { now: centeringStage(centering.stage).text, next: after };
  }
  if (focusing) {
    return { now: `${autofocus.backlash ? 'Backlash' : 'Autofocus'} · ${focusStage(autofocus.stage).text}`, next: after };
  }
  if (run?.stage.stage === 'paused' && run.stage.reason && !running) {
    const { text, tone } = runStage(run.stage);
    return { now: text, next, tone };
  }
  if (held_by) return { now: `Waiting for ${held_by}`, next: after };
  if (starting) {
    if (!running && guiding && run.request.guide?.settings.camera === guiding.request.settings.camera &&
        guiding.stage.stage !== 'guiding' && !guideEnded(guiding.stage)) {
      return { now: guideStage(guiding.stage).text, next };
    }
    if (running?.command === 'expose' && step) {
      return { now: `Exposing · ${stepName(step)}`, next: followingStep(run) };
    }
    return { now: 'Preparing', next };
  }
  if (running) return { now: commandText(running), next: after };
  if (automatic) {
    const { text, tone } = runStage(run.stage);
    const recenter = run.request.center_on && step?.image_type === 'light';
    return { now: text, next: recenter ? `Centre · ${next}` : next, tone };
  }
  if (camera.connection.state !== 'connected' || !camera.state) {
    return { now: 'reason' in camera.connection ? camera.connection.reason : 'Waiting for camera', next: 'Connect', tone: 'warning' };
  }
  const last = run && runEnded(run.stage) ? runStage(run.stage) : undefined;
  return { now: last?.text ?? 'Ready', next: null, tone: last?.tone };
}
