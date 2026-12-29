import type { DeviceSummary, DirectorPlan, DirectorSettings, ExposureSettings, FrameUploads, Nightly, PlannedGoal, PlanStage, PlanStep } from './api/types';
import { coolingDraft, coolingOf, type CoolingDraft } from './cooling';
import { flipDraft, flipOf, type FlipDraft } from './flip';
import { mountDitherOf, runGuideDraft, runGuidingOf, type RunGuideDraft } from './guide';

export const nightTime = new Intl.DateTimeFormat(undefined, { month: 'short', day: 'numeric', hour: 'numeric', minute: '2-digit' });

export function nextNight(n: Nightly) {
  if (n.suspended) return 'Suspended';
  return n.reason ? 'Waiting' : n.next_start_ms ? nightTime.format(n.next_start_ms) : 'Checking dusk';
}

export function plannedCamera(s: ExposureSettings | PlannedGoal, angle?: number) {
  return [
    s.bin != null && `${s.bin}×${s.bin}`,
    s.readout_mode != null && `Mode\u00a0${s.readout_mode}`,
    s.gain != null && `Gain\u00a0${s.gain}`,
    s.offset != null && `Offset\u00a0${s.offset}`,
    angle != null && `PA\u00a0${angle.toFixed(1)}°`,
  ].filter(Boolean).join(' · ');
}

/** One target of a plan, with its goals. */
export interface PlannedTarget {
  key: string;
  goals: PlannedGoal[];
}

/** A plan's goals by target, the most wanted target first. */
export function targetsOf({ goals }: DirectorPlan): PlannedTarget[] {
  const targets = new Map<string, PlannedGoal[]>();
  for (const goal of goals) {
    const key = [goal.project, goal.target, goal.ra_hours, goal.dec_degrees, goal.angle_degrees].join('\n');
    targets.set(key, [...(targets.get(key) ?? []), goal]);
  }
  return [...targets].map(([key, goals]) => ({ key, goals }));
}

/** How far a goal is, such as `2 of 10, 1 pending`. */
export const progressOf = ({ wanted, accepted, pending }: PlannedGoal) =>
  `${accepted} of ${wanted}${pending ? `, ${pending} pending` : ''}`;

/** The settings as the form's fields hold them. */
export interface PlanDraft {
  camera: string;
  filter: string;
  gain: string;
  offset: string;
  guide: RunGuideDraft;
  cooling?: CoolingDraft;
  clouds?: boolean;
  flip: FlipDraft;
  centerSeconds: string;
  sunBelow: string;
  park: boolean;
  resume: boolean;
  upload: boolean;
}

/** The settings as they are, for a form. `guiders` could guide the mount. */
export const planDraft = (settings: DirectorSettings, guiders: readonly DeviceSummary[]): PlanDraft => ({
  camera: settings.camera ?? '',
  filter: settings.filter ?? '',
  gain: settings.gain === null ? '' : String(settings.gain),
  offset: settings.offset === null ? '' : String(settings.offset),
  guide: runGuideDraft(guiders, settings.guide, undefined, settings.mount_dither),
  cooling: coolingDraft(settings.cooling),
  clouds: settings.cloud_guard,
  flip: flipDraft(settings.flip),
  centerSeconds: String(settings.center_seconds),
  sunBelow: String(settings.sun_below_degrees),
  park: settings.park,
  resume: settings.resume,
  upload: settings.upload,
});

const whole = (text: string) => (/^\d+$/.test(text.trim()) ? Number(text) : null);

/** The settings a form's fields make. Null until they are complete. */
export function planSettings(draft: PlanDraft): DirectorSettings | null {
  const [gain, offset] = [whole(draft.gain), whole(draft.offset)];
  if ((draft.gain.trim() && gain === null) || (draft.offset.trim() && offset === null)) return null;
  const cooling = coolingOf(draft.cooling);
  if (cooling === null) return null;
  const mount = mountDitherOf(draft.guide);
  const [guide, flip] = [runGuidingOf(draft.guide), flipOf(draft.flip)];
  const [seconds, below] = [Number(draft.centerSeconds), Number(draft.sunBelow || NaN)];
  if (mount === undefined || guide === undefined || flip === undefined || !(seconds > 0) || !(below >= 0)) return null;
  return {
    camera: draft.camera || null,
    filter: draft.filter.trim() || null,
    gain,
    offset,
    guide,
    ...(mount && { mount_dither: mount }),
    ...(cooling && { cooling }),
    ...(draft.clouds && { cloud_guard: true }),
    flip,
    center_seconds: seconds,
    sun_below_degrees: below,
    park: draft.park,
    resume: draft.resume,
    upload: draft.upload,
  };
}

export const planEnded = ({ stage }: PlanStage) => stage === 'stopped' || stage === 'done';

const STEPS: Record<PlanStep, string> = {
  asking: 'Fetching plan',
  unparking: 'Unparking',
  centering: 'Centring',
  guiding: 'Settling',
  dithering: 'Dithering',
  preparing: 'Preparing frame',
  exposing: 'Exposing',
};

/** Where the plan's run stands, and the notice it deserves. */
export function planStage(at: PlanStage): { text: string; tone?: 'good' | 'warning' } {
  const time = (ms: number) => new Date(ms).toLocaleTimeString();
  switch (at.stage) {
    case 'working':
      return { text: STEPS[at.step] };
    case 'waiting':
      return { text: at.until_ms === null ? at.reason : `${at.reason}. Resumes at ${time(at.until_ms)}` };
    case 'retrying':
      return { text: `Retry at ${time(at.at_ms)}. ${at.reason}`, tone: 'warning' };
    case 'cooling':
      return { text: `Cooling · timeout ${time(at.until_ms)}` };
    case 'awaiting_flip':
      return { text: `Meridian flip at ${time(at.at_ms)}` };
    case 'pausing':
      return { text: 'Pausing' };
    case 'paused':
      return { text: at.reason ? `Paused · ${at.reason}` : 'Paused', tone: 'warning' };
    case 'stopping':
      return { text: 'Stopping after this frame' };
    case 'finishing':
      return { text: 'Parking' };
    case 'stopped':
      return { text: `Stopped. ${at.reason}`, tone: 'warning' };
    case 'done':
      return { text: at.reason, tone: 'good' };
  }
}

/** How the plan's frames get to PSF Guard. Null if there is nothing to say. */
export function uploadsText({ waiting, sent, refused }: FrameUploads): string | null {
  const parts = [
    sent && `${sent} sent`,
    waiting && `${waiting} waiting`,
    refused && `${refused} rejected (saved locally)`,
  ].filter(Boolean);
  return parts.length ? parts.join(', ') : null;
}

/** Whether a camera looks through a filter wheel. */
export const hasWheel = (devices: readonly DeviceSummary[], camera: string | null) => {
  const through = devices.find((d) => d.id === camera)?.looks_through ?? [];
  return devices.some((d) => d.class === 'filter_wheel' && through.includes(d.id));
};

export const NO_FLIP = 'Flip off. Mount tracks past the meridian to its limits.';
