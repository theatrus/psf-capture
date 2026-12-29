import type { RigState } from './api/rig';
import type { DeviceSummary, ExposureRun, PlanRun, RigEvent, SafetyState } from './api/types';

export interface Notice {
  /** A stable source. Changing countdowns or sensor values must not page again. */
  source: string;
  title: string;
  subject: string;
  detail?: string | null;
  action: string;
  href: string;
  tone: 'hold' | 'fault' | 'clear' | 'done';
}

function target(run: ExposureRun) {
  const { request, taken } = run;
  const total = request.steps.reduce((n, s) => n + s.count, 0) * request.rounds;
  return [request.center_on?.name, request.camera, taken.reduce((n, v) => n + v, 0) + '/' + total].filter(Boolean).join(' · ');
}

function planName(run: PlanRun) {
  return [run.target?.name || run.frame?.target || 'Guard', run.taken + ' saved'].join(' · ');
}

function active(rig: RigState): string {
  const plan = rig.director?.run;
  if (plan && !['stopped', 'done'].includes(plan.stage.stage)) return planName(plan);
  const run = rig.exposureRuns.find(r => !['ended', 'done', 'limited'].includes(r.stage.stage));
  return run ? target(run) : '';
}

function work(run: ExposureRun | PlanRun, previous?: ExposureRun | PlanRun | null, plannedCamera?: string | null): Notice | undefined {
  const same = previous?.started_at_ms === run.started_at_ms ? previous : undefined;
  const guard = !('request' in run);
  const camera = guard ? plannedCamera : run.request.camera;
  const base = {
    source: guard ? 'plan' : 'run-' + camera,
    subject: guard ? planName(run) : target(run),
    href: camera ? '/run/' + encodeURIComponent(camera) : '/run',
  };
  const name = guard ? 'Plan' : 'Run';
  const { stage, cloud } = run;
  if (cloud && !same?.cloud) return { ...base, title: 'Cloud hold', tone: 'hold', detail: cloud.blocked || cloud.reason, action: 'Check sky' };
  if (stage.stage === same?.stage.stage && !(same.cloud && !cloud)) return;
  switch (stage.stage) {
    case 'paused':
      if (stage.reason && !cloud) return { ...base, title: name + ' paused', tone: 'hold', detail: stage.reason, action: 'Review hold' };
      break;
    case 'done':
      return { ...base, title: name + ' complete', tone: 'done', action: 'Review frames', href: base.href + '?history=1', detail: 'reason' in stage ? stage.reason : null };
    case 'limited':
    case 'stopped':
      return { ...base, title: name + ' stopped', tone: 'hold', detail: stage.reason, action: 'Check run' };
    case 'working':
    case 'running':
      if (same?.cloud || (same?.stage.stage === 'paused' && same.stage.reason)) {
        return { ...base, title: name + ' resumed', tone: 'clear', action: 'View run' };
      }
  }
}

function deviceNotice(device: DeviceSummary, old: DeviceSummary | undefined, context: string): Notice | undefined {
  const { id, name, connection, state } = device;
  const base = { source: 'device-' + id, subject: [name, context].filter(Boolean).join(' · '), action: 'Check devices', href: '/devices' };
  if (connection.state !== old?.connection.state && 'reason' in connection) {
    return { ...base, title: connection.state === 'lost' ? 'Device lost' : 'Device fault', detail: connection.reason, tone: 'fault' };
  }
  if (connection.state === 'connected' && old && 'reason' in old.connection) {
    return { ...base, title: 'Device reconnected', tone: 'clear' };
  }
  if (state?.class === 'mount' && state.position_state === 'unknown' &&
      old?.state?.class === 'mount' && old.state.position_state !== 'unknown' && device.running?.command !== 'find_home') {
    return { ...base, tone: 'fault', title: 'Position lost', action: 'Check mount', href: '/mount' };
  }
}

function safetyNotice(safety: SafetyState, old: SafetyState | null, subject: string): Notice | undefined {
  const base = { source: 'safety', subject, action: 'Check safety', href: '/safety' };
  const { verdict, trouble, mount_limit: limit, blocked } = safety;
  if (trouble && !old?.trouble) return { ...base, tone: 'fault', title: 'Safety fault', detail: trouble };
  if (verdict.is === 'unsafe' && old?.verdict.is !== 'unsafe') return { ...base, tone: 'fault', title: 'Safety hold', detail: verdict.reason };
  if (limit && !old?.mount_limit) return { ...base, tone: 'fault', title: 'Mount limit', detail: limit, action: 'Check mount', href: '/mount' };
  if (!old) return;
  const overrides = (s: SafetyState) => s.sources.some(x => x.overridden_until_ms != null);
  if (overrides(safety) && !overrides(old)) return { ...base, tone: 'hold', title: 'Safety override' };
  if (verdict.is === 'unwatched' && old.verdict.is !== 'unwatched') return { ...base, tone: 'hold', title: 'Monitor off' };
  if (blocked && !old.blocked && verdict.is !== 'unsafe') return { ...base, tone: 'hold', title: 'Motion blocked', detail: blocked };
  if (!blocked && !trouble && !limit && !overrides(safety) && verdict.is === 'safe' &&
      (old.verdict.is !== 'safe' || old.trouble || old.mount_limit || old.blocked || overrides(old))) {
    return { ...base, tone: 'clear', title: 'Safety clear', action: 'Review rig' };
  }
}

/** Edge detection uses the actual prior stream state. A repeated
 * snapshot, new countdown or a journal backfill cannot create a notice. */
export function alertFor(before: RigState, event: RigEvent, after: RigState): Notice | undefined {
  switch (event.type) {
    case 'exposure_run':
      return work(event.run, before.exposureRuns.find(run => run.request.camera === event.run.request.camera));
    case 'director':
      if (event.director?.run) return work(event.director.run, before.director?.run, event.director.camera);
      break;
    case 'device':
      return deviceNotice(event.device, before.devices.find(d => d.id === event.device.id), active(after));
    case 'automation':
      if (!!event.hold !== !!before.automationHold) return {
        source: 'automation', subject: active(after), href: '/run',
        title: event.hold ? 'Equipment hold' : 'Hold released',
        tone: event.hold ? 'hold' : 'clear', action: event.hold ? 'Review hold' : 'Check run',
      };
      break;
    case 'safety':
      if (event.safety) return safetyNotice(event.safety, before.safety, active(after));
      break;
    case 'autofocus': {
      const stage = event.run.stage;
      if (stage.stage === 'failed' && (before.autofocus?.stage.stage !== 'failed' ||
          before.autofocus.started_at_ms !== event.run.started_at_ms)) return {
        source: 'focus', title: 'AF failed', tone: 'fault', subject: active(after) || event.run.request.camera,
        detail: stage.reason, action: 'Check focus', href: '/focus',
      };
      break;
    }
    case 'guiding': {
      const stage = event.guiding.stage;
      if (stage.stage === before.guiding?.stage.stage) return;
      if (stage.stage === 'held' || stage.stage === 'failed') return {
        source: 'guide', title: stage.stage === 'held' ? 'Guide hold' : 'Guiding failed', tone: 'fault',
        subject: active(after) || event.guiding.request.settings.camera, detail: stage.reason, action: 'Check guiding', href: '/guiding',
      };
      if (stage.stage === 'guiding' && before.guiding?.stage.stage === 'held') return {
        source: 'guide', title: 'Guiding resumed', tone: 'clear', subject: active(after), action: 'Check guiding', href: '/guiding',
      };
      break;
    }
    case 'journal': {
      const { record, seq } = event.entry;
      if (record.kind === 'routine_progress' && record.run.stage.stage === 'failed') return {
        source: 'routine', title: 'Routine failed', tone: 'fault', subject: active(after),
        detail: record.run.stage.reason, action: 'Check routine', href: '/plan?view=routines',
      };
      if (record.kind === 'command_finished' && record.outcome.result === 'uncertain') return {
        source: 'command-' + event.entry.device, title: 'Check equipment', tone: 'fault', subject: active(after) || event.entry.device || '',
        detail: record.outcome.reason, action: 'Review command', href: '/journal?entry=' + seq,
      };
    }
  }
}
