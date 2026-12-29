import type { CenterOn, Target } from './api/types';
import { angle, dms, hms, parseDeclination, parseRightAscension } from './format';

/** A target as it is typed. */
export interface TargetDraft {
  name: string;
  /** Whether the coordinates came with the name, rather than by hand. */
  found: boolean;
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
  ...(draft.found && { found: false, ra: '', dec: '' }),
});

/** A draft that points at a target found by its name. */
export const pointedAt = (draft: TargetDraft, { name, ra_hours, dec_degrees }: Target): TargetDraft => ({
  ...draft,
  name,
  found: true,
  ra: hms(ra_hours, 1),
  dec: dms(dec_degrees),
});

/** What a target is, beside its name: `M 42, cluster with nebula, 1.5° wide`. */
export const targetNote = ({ also, kind, size_arcmin, magnitude }: Target): string =>
  [
    also,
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
  return {
    name: draft.name.trim() || null,
    ra_hours: ra,
    dec_degrees: dec,
    seconds,
    filter: draft.filter || null,
    tolerance_arcsec: tolerance * 60,
    ...(rotate && { angle: { degrees, tolerance: margin } }),
  };
}
