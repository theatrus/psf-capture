import type { DeviceSummary, FlipReport, MeridianFlip } from './api/types';

/** When to flip the mount, as it is typed. */
export interface FlipDraft {
  flips: boolean;
  refocus: boolean;
  park: boolean;
  at: string;
  /** Empty for the flip itself. */
  trackUntil: string;
}

export const flipDraft = (last: MeridianFlip | null | undefined, flips = !!last): FlipDraft => ({
  flips,
  refocus: !!last?.refocus,
  park: !!last?.park_on_failure,
  at: String(last?.at_minutes ?? 5),
  trackUntil: String(last?.track_until_minutes ?? ''),
});

/** The flip a draft means: null for none, undefined until it is complete. */
export function flipOf({ flips, at, trackUntil, refocus, park }: FlipDraft): MeridianFlip | null | undefined {
  if (!flips) return null;
  const flip = { at_minutes: Number(at || NaN), track_until_minutes: trackUntil.trim() ? Number(trackUntil) : null };
  const complete = flip.at_minutes >= 0 && (flip.track_until_minutes ?? flip.at_minutes) <= flip.at_minutes;
  return complete ? { ...flip, ...(refocus && { refocus }), ...(park && { park_on_failure: true }) } : undefined;
}

/** Whether it is known when a mount's targets cross the meridian. */
export const isTimed = (mount: DeviceSummary | undefined) =>
  mount?.state?.class === 'mount' && mount.state.sidereal_zero_ms !== null;

export function flipBusy(report?: FlipReport) {
  return !!report && report.finished_at_ms === null;
}

export function flipHeld(report?: FlipReport) {
  return !!report && !report.acknowledged && (report.stage === 'failed' || report.stage === 'stopped');
}
