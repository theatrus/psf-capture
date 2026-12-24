import type { DeviceSummary, MeridianFlip } from './api/types';

/** When to flip the mount, as it is typed. */
export interface FlipDraft {
  flips: boolean;
  at: string;
  /** Empty for the flip itself. */
  trackUntil: string;
}

export const flipDraft = (last: MeridianFlip | null | undefined, flips = !!last): FlipDraft => ({
  flips,
  at: String(last?.at_minutes ?? 5),
  trackUntil: String(last?.track_until_minutes ?? ''),
});

/** The flip a draft means: null for none, undefined until it is complete. */
export function flipOf({ flips, at, trackUntil }: FlipDraft): MeridianFlip | null | undefined {
  if (!flips) return null;
  const flip = { at_minutes: Number(at || NaN), track_until_minutes: trackUntil.trim() ? Number(trackUntil) : null };
  const complete = flip.at_minutes >= 0 && (flip.track_until_minutes ?? flip.at_minutes) <= flip.at_minutes;
  return complete ? flip : undefined;
}

/** Whether it is known when a mount's targets cross the meridian. */
export const isTimed = (mount: DeviceSummary | undefined) =>
  mount?.state?.class === 'mount' && mount.state.sidereal_zero_ms !== null;
