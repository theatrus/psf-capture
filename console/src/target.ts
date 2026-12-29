import type { CenterOn, Motion, Target } from './api/types';
import { angle, dms, hms, parseDeclination, parseRightAscension } from './format';

/** A target as it is typed. */
export interface TargetDraft {
  name: string;
  /** Whether the coordinates came with the name, rather than by hand. */
  found: boolean;
  /** The exact server sample, independent of the two rounded inputs. */
  moving?: { name: string; ra_hours: number; dec_degrees: number; motion: Motion };
  ra: string;
  dec: string;
  seconds: string;
  filter: string;
  /** In arcminutes, unlike the API's. */
  tolerance: string;
  positionAngle: string;
  angleTolerance: string;
}

export const targetDraft = (on?: CenterOn | null): TargetDraft => ({
  name: on?.name ?? '',
  found: !!on?.name,
  moving: on?.motion ? { name: on.name ?? '', ra_hours: on.ra_hours, dec_degrees: on.dec_degrees, motion: on.motion } : undefined,
  ra: on ? hms(on.ra_hours, 1) : '',
  dec: on ? dms(on.dec_degrees) : '',
  seconds: String(on?.seconds ?? 5),
  positionAngle: String(on?.angle?.degrees ?? ''),
  angleTolerance: String(on?.angle?.tolerance ?? 0.5),
  filter: on?.filter ?? '',
  tolerance: String(on ? Number((on.tolerance_arcsec / 60).toFixed(3)) : 1),
});

/** A draft under another name. Coordinates that came with the old one go,
 *  or a slew under the new name would end up at the old target. */
export const renamed = (draft: TargetDraft, name: string): TargetDraft => ({
  ...draft,
  name,
  ...(draft.found && { found: false, moving: undefined, ra: '', dec: '' }),
});

/** A draft that points at a target found by its name. */
export const pointedAt = (draft: TargetDraft, { name, ra_hours, dec_degrees, motion }: Target): TargetDraft => ({
  ...draft,
  name,
  found: true,
  moving: motion ? { name, ra_hours, dec_degrees, motion } : undefined,
  ra: hms(ra_hours, 1),
  dec: dms(dec_degrees),
});

export const utc = (ms: number, seconds = false) => new Date(ms).toJSON()?.slice(5, seconds ? 19 : 16).replace('T', ' ') ?? '—';
export const positionTime = (motion: Motion) => `${motion.source} · ${utc(motion.sampled_at_ms)} UTC`;
export function coverage(motion: Motion) {
  const first = utc(motion.valid_from_ms);
  const last = utc(motion.valid_until_ms);
  const sameDay = first !== '—' && first.slice(0, 5) === last.slice(0, 5);
  return `${first} – ${sameDay ? last.slice(6) : last} UTC`;
}

/** What a target is, beside its name: `M 42, cluster with nebula, 1.5° wide`. */
export const targetNote = ({ also, kind, size_arcmin, magnitude, motion }: Target): string =>
  [
    also,
    motion && positionTime(motion),
    // not "h II region"
    kind.startsWith('H II') ? kind : kind.toLowerCase(),
    size_arcmin && `${angle(size_arcmin * 60)} wide`,
    // of little use for what is wide and faint
    !size_arcmin && magnitude !== null && `magnitude ${magnitude.toFixed(1)}`,
  ]
    .filter(Boolean)
    .join(', ');

/** The target a draft means, or null until it is complete. */
export function targetOf(draft: TargetDraft): CenterOn | null {
  const [ra, dec] = [parseRightAscension(draft.ra), parseDeclination(draft.dec)];
  const degrees = Number(draft.positionAngle);
  const margin = Number(draft.angleTolerance);
  const rotate = !!draft.positionAngle.trim();
  if (rotate && !(degrees >= 0 && degrees < 360 && margin >= 0.01 && margin <= 10)) return null;
  const [seconds, tolerance] = [Number(draft.seconds), Number(draft.tolerance)];
  if (ra === null || dec === null || !(seconds > 0) || !(tolerance > 0)) return null;
  const { moving } = draft;
  if (moving && (moving.name !== draft.name ||
    hms(moving.ra_hours, 1) !== draft.ra || dms(moving.dec_degrees) !== draft.dec)) return null;
  return {
    name: draft.name.trim() || null,
    ra_hours: moving?.ra_hours ?? ra,
    dec_degrees: moving?.dec_degrees ?? dec,
    ...(moving && { motion: moving.motion }),
    seconds,
    filter: draft.filter || null,
    tolerance_arcsec: tolerance * 60,
    ...(rotate && { angle: { degrees, tolerance: margin } }),
  };
}
