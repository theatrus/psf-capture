import type { CalibrationPolicy, DeviceSummary, GuideSettings, MountDither, RunGuiding } from './api/types';

export const policyLabel = (policy: GuideSettings['poor_calibration']) =>
  policy === 'hold' ? 'Hold' : policy === 'recalibrate' ? 'Retry once' : 'Warn';

/** How to guide, as it is typed. */
export interface GuideDraft {
  camera: string;
  path: 'scope' | 'off_axis';
  seconds: string;
  /** Empty if it is not known. */
  scale: string;
  settlePixels: string;
  settleSeconds: string;
  settleWithin: string;
  policy?: CalibrationPolicy;
  ra?: 'hysteresis' | 'predictive';
  worm?: string;
}

/** The cameras that look through a mount, and so could guide it. The
 *  likeliest guide camera, with the least equipment before it, comes
 *  first. */
export function guideCameras(devices: readonly DeviceSummary[]): DeviceSummary[] {
  const mounts = devices.filter((d) => d.class === 'mount' &&
    (d.state?.class !== 'mount' || d.state.can_guide)).map((d) => d.id);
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
    path: known && last?.off_axis ? 'off_axis' : 'scope',
    seconds: String(last?.seconds ?? 2),
    scale: known && last?.scale_arcsec ? String(last.scale_arcsec) : scaleOf(camera),
    settlePixels: String(last?.settle_pixels ?? 1.5),
    settleSeconds: String(last?.settle_seconds ?? 10),
    settleWithin: String(last?.settle_within_seconds ?? 60),
    policy: last?.poor_calibration ?? 'warn',
    ra: last?.predictive_pec ? 'predictive' : 'hysteresis',
    worm: String(last?.predictive_pec?.worm_seconds ?? ''),
  };
}

/** A draft for another camera, whose scale is its own. */
export const guidedBy = (draft: GuideDraft, camera: DeviceSummary): GuideDraft => ({
  ...draft,
  camera: camera.id,
  path: 'scope',
  scale: scaleOf(camera),
  worm: '',
});

const whole = (text: string) => (/^\d+$/.test(text.trim()) ? Number(text) : null);

export function wormError(draft: GuideDraft): string | null {
  if (draft.ra !== 'predictive' || !draft.worm?.trim()) return null;
  const period = Number(draft.worm);
  if (!(period >= 1 && period <= 86400)) return 'Use 1–86400 s or leave blank.';
  if (period <= Number(draft.seconds) * 2) return 'Keep exposures shorter than half a worm cycle.';
  return null;
}

/** The settings a draft means, or null until it is complete. */
export function settingsOf(draft: GuideDraft): GuideSettings | null {
  const [seconds, pixels] = [Number(draft.seconds), Number(draft.settlePixels)];
  const scale = draft.scale.trim() ? Number(draft.scale) : null;
  const [settle, within] = [whole(draft.settleSeconds), whole(draft.settleWithin)];
  if (!draft.camera || !(seconds > 0) || !(pixels > 0) || (scale !== null && !(scale > 0))) return null;
  if (settle === null || within === null || settle > within || wormError(draft)) return null;
  return {
    camera: draft.camera,
    off_axis: draft.path === 'off_axis',
    seconds,
    scale_arcsec: scale,
    settle_pixels: pixels,
    settle_seconds: settle,
    settle_within_seconds: within,
    ...(draft.policy && draft.policy !== 'warn' ? { poor_calibration: draft.policy } : {}),
    ...(draft.ra === 'predictive' ? {
      predictive_pec: draft.worm?.trim() ? { worm_seconds: Number(draft.worm) } : {},
    } : {}),
  };
}

/** How to guide lights and dither between them, as it is typed. */
export interface RunGuideDraft {
  guides: boolean;
  followTarget?: boolean;
  guide: GuideDraft;
  interrupt: boolean;
  grace: string;
  retries: string;
  mount?: boolean;
  radius?: string;
  settle?: string;
  raOnly?: boolean;
  dithers: boolean;
  every: string;
  pixels: string;
}

/** The last guiding of lights. For who had none, how the mount was `guided`
 *  otherwise. */
export function runGuideDraft(
  cameras: readonly DeviceSummary[],
  last: RunGuiding | null | undefined,
  guided?: GuideSettings,
  mount?: MountDither,
): RunGuideDraft {
  return {
    guides: !!last,
    followTarget: last?.follow_target ?? false,
    interrupt: last?.loss?.interrupt ?? false,
    grace: String(last?.loss?.after_seconds ?? 30),
    retries: String(last?.loss?.retries ?? 2),
    guide: last
      ? { ...guideDraft(cameras, last.settings), camera: last.settings.camera, scale: String(last.settings.scale_arcsec ?? '') }
      : guideDraft(cameras, guided),
    dithers: last?.dither !== null,
    every: String(mount?.every ?? last?.dither?.every ?? 1),
    mount: !!mount,
    radius: String(mount?.radius_ms ?? 250),
    settle: String(mount?.settle_seconds ?? 2),
    raOnly: mount?.ra_only ?? false,
    pixels: String(last?.dither?.pixels ?? 5),
  };
}

export function pulseMount(devices: readonly DeviceSummary[], camera?: string | null) {
  const path = devices.find(d => d.id === camera)?.looks_through;
  return devices.some(d => path?.includes(d.id) && d.state?.class === 'mount' && d.state.can_guide);
}

export function mountDitherOf(draft: RunGuideDraft): MountDither | null | undefined {
  if (!draft.mount) return null;
  const every = whole(draft.every);
  const radius = whole(draft.radius ?? '250');
  const settle = Number(draft.settle ?? '2');
  if (draft.guides || !every || every > 0xffff_ffff || !radius || radius > 1500 ||
      !(settle >= 0.1 && settle <= 60)) return undefined;
  return { every, radius_ms: radius, settle_seconds: settle, ra_only: !!draft.raOnly };
}

/** The guiding a draft means: null for none, undefined until it is
 *  complete. */
export function runGuidingOf(draft: RunGuideDraft): RunGuiding | null | undefined {
  if (!draft.guides) return null;
  const settings = settingsOf(draft.guide);
  if (!settings || (draft.followTarget && !settings.scale_arcsec)) return undefined;
  const follow = draft.followTarget ? { follow_target: true } : {};
  const grace = draft.grace ?? '30';
  const retries = whole(draft.retries ?? '2');
  const after = Number(grace);
  if (!grace.trim() || !(after >= 0 && after <= 3600) || retries === null || retries > 5) return undefined;
  const loss = { after_seconds: after, interrupt: !!draft.interrupt, retries };
  if (!draft.dithers) return { ...follow, settings, loss, dither: null };
  const [every, pixels] = [whole(draft.every), Number(draft.pixels)];
  return every && pixels > 0 ? { ...follow, settings, loss, dither: { every, pixels } } : undefined;
}
