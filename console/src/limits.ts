import type { RunLimits } from './api/types';

export type LimitDraft = { stop: string; altitude: string; dawn: boolean };

export function localTime(ms: number) {
  return new Date(ms - new Date(ms).getTimezoneOffset() * 60_000).toISOString().slice(0, 19);
}

export const limitDraft = (limits?: RunLimits): LimitDraft => ({
  stop: limits?.stop_at_ms == null ? '' : localTime(limits.stop_at_ms),
  altitude: String(limits?.min_altitude_degrees ?? ''),
  dawn: limits?.dawn ?? false,
});

export function limitsOf({ stop, altitude, dawn }: LimitDraft): RunLimits | undefined {
  if (!stop && !altitude && !dawn) return;
  return {
    stop_at_ms: stop ? new Date(stop).getTime() : null,
    min_altitude_degrees: altitude ? Number(altitude) : null,
    dawn,
  };
}

export function limitProblem(limits: RunLimits | undefined, site: boolean, center: boolean) {
  if (!limits) return;
  const { dawn, stop_at_ms: stop, min_altitude_degrees: floor } = limits;
  if (stop !== null && (!Number.isFinite(stop) || stop < 0)) return 'Check stop time';
  if (!site && (floor !== null || dawn)) return 'Set site';
  if (floor !== null && !center) return 'Choose target';
  if (floor !== null && !(floor >= 0 && floor <= 90)) return 'Use 0–90°';
}
