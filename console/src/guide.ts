import type { DeviceSummary, GuideSettings } from './api/types';

/** How to guide, as it is typed. */
export interface GuideDraft {
  camera: string;
  seconds: string;
  /** Empty if it is not known. */
  scale: string;
  settlePixels: string;
  settleSeconds: string;
  settleWithin: string;
}

/** The cameras that look through a mount, and so could guide it. The
 *  likeliest guide camera, with the least equipment before it, comes
 *  first. */
export function guideCameras(devices: readonly DeviceSummary[]): DeviceSummary[] {
  const mounts = devices.filter((d) => d.class === 'mount').map((d) => d.id);
  return devices
    .filter((d) => d.class === 'camera' && d.looks_through.some((id) => mounts.includes(id)))
    .sort((a, b) => a.looks_through.length - b.looks_through.length);
}

/** A camera's image scale, if one of its frames was solved. */
function scaleOf(camera: DeviceSummary | undefined): string {
  const solve = camera?.state?.class === 'camera' ? camera.state.last_solve : null;
  return solve?.result === 'solved' ? solve.solution.scale_arcsec.toFixed(2) : '';
}

/** The last settings, or the usual ones for a camera. */
export function guideDraft(cameras: readonly DeviceSummary[], last?: GuideSettings | null): GuideDraft {
  const known = cameras.find((c) => c.id === last?.camera);
  const camera = known ?? cameras[0];
  return {
    camera: camera?.id ?? '',
    seconds: String(last?.seconds ?? 2),
    scale: known && last?.scale_arcsec ? String(last.scale_arcsec) : scaleOf(camera),
    settlePixels: String(last?.settle_pixels ?? 1.5),
    settleSeconds: String(last?.settle_seconds ?? 10),
    settleWithin: String(last?.settle_within_seconds ?? 60),
  };
}

/** A draft for another camera, whose scale is its own. */
export const guidedBy = (draft: GuideDraft, camera: DeviceSummary): GuideDraft => ({
  ...draft,
  camera: camera.id,
  scale: scaleOf(camera),
});

const whole = (text: string) => (/^\d+$/.test(text.trim()) ? Number(text) : null);

/** The settings a draft means, or null until it is complete. */
export function settingsOf(draft: GuideDraft): GuideSettings | null {
  const [seconds, pixels] = [Number(draft.seconds), Number(draft.settlePixels)];
  const scale = draft.scale.trim() ? Number(draft.scale) : null;
  const [settle, within] = [whole(draft.settleSeconds), whole(draft.settleWithin)];
  if (!draft.camera || !(seconds > 0) || !(pixels > 0) || (scale !== null && !(scale > 0))) return null;
  if (settle === null || within === null || settle > within) return null;
  return {
    camera: draft.camera,
    seconds,
    scale_arcsec: scale,
    settle_pixels: pixels,
    settle_seconds: settle,
    settle_within_seconds: within,
  };
}
