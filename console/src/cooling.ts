import type { Cooler, RunCooling } from './api/types';

export interface CoolingDraft {
  target: string;
  tolerance: string;
  wait: string;
  settle: string;
}

export function coolingDraft(c?: RunCooling): CoolingDraft | undefined {
  return c && { target: String(c.target_c), tolerance: String(c.tolerance_c),
    wait: String(c.within_seconds), settle: String(c.settle_seconds) };
}

/** Absent means no cooling. Null means the operator still has edits to make. */
export function coolingOf(d?: CoolingDraft, cooler?: Cooler | null): RunCooling | null | undefined {
  if (!d) return;
  const target = Number(d.target);
  const tolerance = Number(d.tolerance);
  const wait = Number(d.wait);
  const settle = Number(d.settle);
  if (Object.values(d).some(s => s.trim() === '') || cooler === null ||
      (cooler && (target < cooler.min_c || target > cooler.max_c)) ||
      !Number.isInteger(target) || !(tolerance >= 0.1 && tolerance <= 10) ||
      !Number.isInteger(wait) || wait < 1 || wait > 7200 ||
      !Number.isInteger(settle) || settle < 0 || settle >= wait) return null;
  return { target_c: target, tolerance_c: tolerance, within_seconds: wait, settle_seconds: settle };
}
