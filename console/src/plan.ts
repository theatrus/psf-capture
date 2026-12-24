import type { DeviceSummary, DirectorPlan, DirectorSettings, PlannedGoal } from './api/types';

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
}

export const planDraft = ({ camera, filter, gain, offset }: DirectorSettings): PlanDraft => ({
  camera: camera ?? '',
  filter: filter ?? '',
  gain: gain === null ? '' : String(gain),
  offset: offset === null ? '' : String(offset),
});

const whole = (text: string) => (/^\d+$/.test(text.trim()) ? Number(text) : null);

/** The settings a form's fields make. Null if a number is none. */
export function planSettings(draft: PlanDraft): DirectorSettings | null {
  const [gain, offset] = [whole(draft.gain), whole(draft.offset)];
  if ((draft.gain.trim() && gain === null) || (draft.offset.trim() && offset === null)) return null;
  return { camera: draft.camera || null, filter: draft.filter.trim() || null, gain, offset };
}

/** Whether a camera looks through a filter wheel. */
export const hasWheel = (devices: readonly DeviceSummary[], camera: string | null) => {
  const through = devices.find((d) => d.id === camera)?.looks_through ?? [];
  return devices.some((d) => d.class === 'filter_wheel' && through.includes(d.id));
};
