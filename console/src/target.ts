import type { CenterOn } from './api/types';
import { dms, hms, parseDeclination, parseRightAscension } from './format';

/** A target as it is typed. */
export interface TargetDraft {
  name: string;
  ra: string;
  dec: string;
  seconds: string;
  filter: string;
  /** In arcminutes, unlike the API's. */
  tolerance: string;
}

export const targetDraft = (on?: CenterOn | null): TargetDraft => ({
  name: on?.name ?? '',
  ra: on ? hms(on.ra_hours, 1) : '',
  dec: on ? dms(on.dec_degrees) : '',
  seconds: String(on?.seconds ?? 5),
  filter: on?.filter ?? '',
  tolerance: String(on ? Number((on.tolerance_arcsec / 60).toFixed(3)) : 1),
});

/** The target a draft means, or null until it is complete. */
export function targetOf(draft: TargetDraft): CenterOn | null {
  const [ra, dec] = [parseRightAscension(draft.ra), parseDeclination(draft.dec)];
  const [seconds, tolerance] = [Number(draft.seconds), Number(draft.tolerance)];
  if (ra === null || dec === null || !(seconds > 0) || !(tolerance > 0)) return null;
  return {
    name: draft.name.trim() || null,
    ra_hours: ra,
    dec_degrees: dec,
    seconds,
    filter: draft.filter || null,
    tolerance_arcsec: tolerance * 60,
  };
}
