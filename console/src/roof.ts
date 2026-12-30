import type { RigState } from './api/rig';
import type { SafetySourceState } from './api/types';
import { runEnded } from './format';
import { planEnded } from './plan';

export function occupied(rig: RigState): string | undefined {
  if (rig.link !== 'live' || !rig.safety) return 'Reconnect';
  if (rig.safety.acting) return 'Wait for safety';
  const plan = rig.director?.run;
  if (plan && !planEnded(plan.stage) && plan.stage.stage !== 'paused') return 'Pause plan';
  if (rig.exposureRuns.some(r => !runEnded(r.stage) && r.stage.stage !== 'paused')) return 'Pause run';
  if (rig.routines?.active.length) return 'Finish routine';
  const busy = rig.devices.find(d => d.reservation || d.running || d.held_by);
  if (busy) return `Release ${busy.name}`;
}

export function roofBlock(rig: RigState, source: SafetySourceState, follow = false): string | undefined {
  const work = occupied(rig);
  if (work || !rig.safety) return work ?? 'Reconnect';
  if (rig.recovery && ['checking', 'blocked', 'review'].includes(rig.recovery.phase)) return 'Check Run';
  if (rig.safety.sources.some(s => s.dome && ['starting', 'following', 'stopping', 'interrupted', 'unconfirmed'].includes(s.dome.phase))) return 'Check dome';
  const enabled = rig.safety.sources.filter(s => s.enabled);
  if (enabled.some(s => s.drill || s.overridden_until_ms != null)) return 'End drill or override';
  if (!enabled.some(s => s.kind === 'monitor')) return 'Connect a safety monitor';
  const problem = enabled.find(s => s.failed_checks || (s.kind === 'roof'
    ? !['closed', 'open'].includes(s.reading?.roof ?? '') || !['safe', 'unsafe'].includes(s.phase)
    : s.phase !== 'safe' || !s.permits));
  if (problem) return `Check ${problem.name}`;
  if (source.reading?.roof !== (follow ? 'open' : 'closed')) return 'Check shutter';
  if (!follow && source.dome?.slaved) return 'Stop external follow';
  if (source.dome?.moving) return 'Wait for dome';
  const mounts = rig.devices.filter(d => d.class === 'mount');
  if (!mounts.length || mounts.some(d => d.connection.state !== 'connected')) return 'Connect mount';
  if (follow) {
    if (rig.safety.verdict.is !== 'safe' || rig.safety.trouble || rig.safety.mount_limit) return 'Check Safety';
    if (mounts.length !== 1 || mounts.some(d => d.state?.class !== 'mount' || d.state.position_state === 'unknown' || d.state.slewing || d.state.fault)) return 'Check mount';
    return;
  }
  if (mounts.some(d => d.state?.class !== 'mount' || !d.state.parked
    || d.state.tracking || d.state.slewing || d.state.position_state === 'unknown')) return 'Verify park';
}
