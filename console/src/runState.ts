import type { RigState } from './api/rig';
import type { DeviceSummary, ExposureRun, PlanRun } from './api/types';
import {
  centeringEnded, centeringStage, commandText, focusEnded, focusStage, guideEnded, guideStage,
  nextStep, runEnded, runStage, runTaken, stepName,
} from './format';
import { planEnded, planStage } from './plan';

export type RunState = {
  now: string;
  next: string;
  tone?: 'good' | 'warning' | 'error';
};

/** The step after the current exposure, including across a round boundary. */
export function followingStep(run: ExposureRun): string {
  const i = nextStep(run);
  if (i === null) return 'Finish run';
  const taken = run.taken.map((n, index) => index === i ? n + 1 : n);
  const following = nextStep({ ...run, taken });
  return following === null ? 'Finish run' : `#${runTaken(run) + 2} · ${stepName(run.request.steps[following])}`;
}

/** The scheduler picks its next goal after the frame. Never predict a target. */
function planState(run: PlanRun): RunState {
  const { stage, frame } = run;
  const { text, tone } = planStage(stage);
  const name = frame && `${frame.target} · ${frame.filter} · ${frame.seconds} s`;
  const exposing = stage.stage === 'working' && stage.step === 'exposing';
  const next = stage.stage === 'stopping' || stage.stage === 'finishing'
    ? 'End plan' : !exposing && name ? name : 'Check plan';
  return { now: exposing && name ? `Exposing · ${name}` : text, next, tone };
}

export function runState(rig: RigState, camera: DeviceSummary, run?: ExposureRun): RunState {
  const { director, centering, autofocus, guiding } = rig;
  const { running, held_by } = camera;
  const plan = director?.camera === camera.id && director.run;
  if (plan && !planEnded(plan.stage)) return planState(plan);
  const automatic = run && !runEnded(run.stage);
  const starting = automatic && run.stage.stage === 'running';
  const manually = !automatic || run.stage.stage === 'paused';
  const upcoming = automatic ? nextStep(run) : null;
  const step = run && upcoming !== null ? run.request.steps[upcoming] : null;
  const next = step ? stepName(step) : 'Finish run';

  if (automatic && !starting && !manually) {
    const { text, tone } = runStage(run.stage);
    const stage = run.stage.stage;
    return { now: text, next: stage === 'ending' ? 'End run' : stage === 'pausing' ? 'Manual' : next, tone };
  }
  if (run?.stage.stage === 'paused' && run.stage.reason) {
    const { text, tone } = runStage(run.stage);
    return { now: text, next, tone };
  }
  const after = automatic ? next : 'Ready';
  if (centering?.request.camera === camera.id && !centeringEnded(centering.stage)) {
    return { now: centeringStage(centering.stage).text, next: after };
  }
  if (autofocus?.request.camera === camera.id && !focusEnded(autofocus.stage)) {
    return { now: focusStage(autofocus.stage).text, next: after };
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
  if (running) return { now: commandText(running), next: automatic ? 'Paused' : 'Ready' };
  if (automatic) {
    const { text, tone } = runStage(run.stage);
    const recenter = run.request.center_on && step?.image_type === 'light';
    return { now: text, next: recenter ? `Centre · ${next}` : next, tone };
  }
  if (camera.connection.state !== 'connected' || !camera.state) {
    return { now: 'reason' in camera.connection ? camera.connection.reason : 'Waiting for camera', next: 'Connect', tone: 'warning' };
  }
  const last = run && runStage(run.stage);
  return { now: last?.text ?? 'Ready', next: 'New run', tone: last?.tone };
}
