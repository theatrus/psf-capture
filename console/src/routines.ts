import type { RoutineHook, RoutineRun, RoutineStep } from './api/types';

export const hooks: Record<RoutineHook, string> = {
  session_start: 'Run start',
  after_each_exposure: 'Light saved',
  session_end: 'Run end',
  before_new_target: 'Before target',
  after_new_target: 'On target',
  after_each_target: 'Leave target',
  after_target_complete: 'Target complete',
  before_wait: 'Before wait',
  after_wait: 'After wait',
  unsafe: 'Unsafe',
  safe: 'Safe again',
};

export const operations: Record<RoutineStep['op'], string> = {
  snapshot: 'Snapshot',
  note: 'Note',
  check_device: 'Check device',
  check_tracking: 'Check tracking',
  wait: 'Wait',
  cool: 'Cool',
  autofocus: 'Autofocus',
  dither: 'Dither',
};

export const results: Record<RoutineRun['stage']['stage'], string> = {
  running: 'Running',
  cancelling: 'Cancelling',
  cancelled: 'Cancelled',
  failed: 'Failed',
  complete: 'Done',
  interrupted: 'Interrupted',
};

export function stepText(step: RoutineStep) {
  const title = operations[step.op];
  switch (step.op) {
    case 'note': return step.text;
    case 'check_device': return 'Check ' + step.device;
    case 'wait': return 'Wait ' + step.seconds + ' s';
    case 'cool': return 'Cool to ' + step.policy.target_c + ' °C';
    case 'autofocus': return 'AF · ' + step.request.seconds + ' s · step ' + step.request.step;
    case 'dither': return 'Dither · ' + step.pixels + ' px';
    default: return title;
  }
}

export function routineStatus(run: RoutineRun, paused: boolean) {
  const current = run.results.length;
  const step = run.steps[current];
  const next = run.steps[current + 1];
  return {
    now: run.stage.stage === 'cancelling' ? 'Cancelling ' + run.name
      : step ? run.name + ' · ' + stepText(step) : run.name,
    next: next ? stepText(next) : !run.hook ? (paused ? 'Paused' : 'Manual')
      : run.hook === 'session_end' ? 'Finish' : 'Check run',
    tone: undefined,
  };
}
