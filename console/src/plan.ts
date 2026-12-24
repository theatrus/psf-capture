import type { DeviceSummary, DirectorPlan, DirectorSettings, FrameUploads, PlannedGoal, PlanStage, PlanStep } from './api/types';
import { flipDraft, flipOf, type FlipDraft } from './flip';
import { runGuideDraft, runGuidingOf, type RunGuideDraft } from './guide';

/** One target of a plan, with its goals. */
export interface PlannedTarget {
  key: string;
  goals: PlannedGoal[];
}

/** A plan's goals by target, the most wanted target first. */
export function targetsOf({ goals }: DirectorPlan): PlannedTarget[] {
  const targets = new Map<string, PlannedGoal[]>();
  for (const goal of goals) {
    const key = [goal.project, goal.target, goal.ra_hours, goal.dec_degrees].join('\n');
    targets.set(key, [...(targets.get(key) ?? []), goal]);
  }
  return [...targets].map(([key, goals]) => ({ key, goals }));
}

/** How far a goal is, such as `2 of 10, 1 to judge`. */
export const progressOf = ({ wanted, accepted, pending }: PlannedGoal) =>
  `${accepted} of ${wanted}${pending ? `, ${pending} to judge` : ''}`;

/** The settings as the form's fields hold them. */
export interface PlanDraft {
  camera: string;
  filter: string;
  gain: string;
  offset: string;
  guide: RunGuideDraft;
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
  guide: runGuideDraft(guiders, settings.guide),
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
  const [guide, flip] = [runGuidingOf(draft.guide), flipOf(draft.flip)];
  const [seconds, below] = [Number(draft.centerSeconds), Number(draft.sunBelow || NaN)];
  if (guide === undefined || flip === undefined || !(seconds > 0) || !(below >= 0)) return null;
  return {
    camera: draft.camera || null,
    filter: draft.filter.trim() || null,
    gain,
    offset,
    guide,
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
  asking: 'Asking PSF Guard for work',
  unparking: 'Unparking the mount',
  centering: 'Centring on the target',
  guiding: 'Waiting for steady guiding',
  dithering: 'Dithering',
  preparing: 'Getting ready for the next frame',
  exposing: 'Exposing',
};

/** Where the plan's run stands, and the notice it deserves. */
export function planStage(at: PlanStage): { text: string; tone?: 'good' | 'warning' } {
  const time = (ms: number) => new Date(ms).toLocaleTimeString();
  switch (at.stage) {
    case 'working':
      return { text: STEPS[at.step] };
    case 'waiting':
      return { text: at.until_ms === null ? at.reason : `${at.reason}. It goes on at ${time(at.until_ms)}` };
    case 'retrying':
      return { text: `Something failed, and is tried again at ${time(at.at_ms)}. ${at.reason}`, tone: 'warning' };
    case 'awaiting_flip':
      return { text: `Waiting to flip the mount at ${time(at.at_ms)}` };
    case 'stopping':
      return { text: 'Stopping after this frame' };
    case 'finishing':
      return { text: 'Putting the mount to rest' };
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
    refused && `${refused} not wanted there, and kept here`,
  ].filter(Boolean);
  return parts.length ? parts.join(', ') : null;
}

/** Whether a camera looks through a filter wheel. */
export const hasWheel = (devices: readonly DeviceSummary[], camera: string | null) => {
  const through = devices.find((d) => d.id === camera)?.looks_through ?? [];
  return devices.some((d) => d.class === 'filter_wheel' && through.includes(d.id));
};
