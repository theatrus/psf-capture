import type { DeviceSummary } from './api/types';

/** The filters before a camera. */
export function filtersOf(devices: readonly DeviceSummary[], camera: string): string[] {
  const through = devices.find((d) => d.id === camera)?.looks_through ?? [];
  const wheel = devices.find((d) => d.class === 'filter_wheel' && through.includes(d.id));
  return wheel?.state?.class === 'filter_wheel' ? wheel.state.slots : [];
}

/** The camera with the most equipment before it, which is not the guide
 *  camera. */
export const mostEquipped = (cameras: readonly DeviceSummary[]) =>
  [...cameras].sort((a, b) => b.looks_through.length - a.looks_through.length)[0];
