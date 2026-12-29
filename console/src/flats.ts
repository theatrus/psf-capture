import type { AutoFlat, ExposureStep } from './api/types';

export interface FlatDraft {
  source: AutoFlat['source'];
  target: string;
  tolerance: string;
  min: string;
  max: string;
  rotation: string;
  brightness: string;
}

export const flatDraft = (value?: AutoFlat): FlatDraft => ({
  source: value?.source ?? 'panel',
  target: String(value?.target_adu ?? 30000),
  tolerance: String(value?.tolerance_percent ?? 5),
  min: String(value?.min_seconds ?? 0.01),
  max: String(value?.max_seconds ?? 30),
  rotation: String(value?.rotation ?? ''),
  brightness: String(value?.brightness ?? ''),
});

export const flatOf = (value: FlatDraft): AutoFlat => ({
  source: value.source,
  target_adu: Number(value.target),
  tolerance_percent: Number(value.tolerance),
  min_seconds: Number(value.min),
  max_seconds: Number(value.max),
  ...(value.source === 'panel' && value.brightness && { brightness: Number(value.brightness) }),
  ...(value.rotation !== '' && { rotation: Number(value.rotation) }),
});

export function flatProblem({ seconds, auto_flat: flat }: ExposureStep, maxLevel?: number | null) {
  if (!flat) return null;
  const { target_adu: adu, tolerance_percent: tolerance, min_seconds: min, max_seconds: max, rotation } = flat;
  if (flat.brightness != null) {
    if (!maxLevel) return 'Connect a lamp';
    if (!Number.isInteger(flat.brightness) || flat.brightness < 1 || flat.brightness > maxLevel) return `Use lamp level 1–${maxLevel}`;
  }
  if (!Number.isInteger(adu) || adu < 1000 || adu > 60000) return 'Use 1000–60000 ADU';
  if (tolerance < 1 || tolerance > 20 || adu * (1 + tolerance / 100) >= 65000) return 'Lower the target or use 1–20%';
  if (!(0 < min && min <= seconds && seconds <= max && max <= 3600)) return 'Start within exposure limits';
  if (rotation != null && !(rotation >= 0 && rotation < 360)) return 'Use 0° to under 360°';
  return null;
}
