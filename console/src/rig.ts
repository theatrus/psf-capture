import { runEnded } from './format';
import type { DeviceSummary, ExposureRun } from './api/types';

/** The filters before a camera. */
export function filtersOf(devices: readonly DeviceSummary[], camera: string): string[] {
  const through = devices.find((d) => d.id === camera)?.looks_through ?? [];
  const wheel = devices.find((d) => d.class === 'filter_wheel' && through.includes(d.id));
  return wheel?.state?.class === 'filter_wheel' ? wheel.state.slots : [];
}

/** The camera with the most equipment before it, which is not the guide
 *  camera. */
export const mostEquipped = <T extends DeviceSummary>(cameras: readonly T[]) =>
  [...cameras].sort((a, b) => b.looks_through.length - a.looks_through.length)[0];

/** A URL takes priority. Otherwise follow an active run, then the main camera. */
export function cameraFor<T extends DeviceSummary>(
  cameras: readonly T[],
  runs: readonly ExposureRun[],
  chosen?: string,
): T | undefined {
  if (chosen) return cameras.find((c) => c.id === chosen);
  const active = cameras.find((c) => runs.some((r) => r.request.camera === c.id && !runEnded(r.stage)));
  return active ?? mostEquipped(cameras);
}
