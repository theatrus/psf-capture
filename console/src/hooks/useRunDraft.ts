import { createContext, useContext, type Dispatch, type SetStateAction } from 'react';
import type { ExposureRun, ExposureStep, ImageType } from '../api/types';
import { flatDraft, flatOf, type FlatDraft } from '../flats';
import type { CoolingDraft } from '../cooling';
import type { FlipDraft } from '../flip';
import type { LimitDraft } from '../limits';
import type { RunGuideDraft } from '../guide';
import type { TargetDraft } from '../target';

export interface StepDraft {
  key: number;
  flat?: FlatDraft;
  settings?: ExposureStep['settings'];
  filter: string;
  seconds: string;
  type: ImageType;
  count: string;
}

export const stepDraft = (key: number, step?: ExposureStep): StepDraft => ({
  key,
  flat: step?.auto_flat && flatDraft(step.auto_flat),
  settings: step?.settings,
  filter: step?.filter ?? '',
  seconds: String(step?.seconds ?? 60),
  type: step?.image_type ?? 'light',
  count: String(step?.count ?? 10),
});

interface Draft {
  name?: string;
  steps: StepDraft[];
  rounds: string;
  center: boolean;
  draftTarget: TargetDraft;
  draftFlip: FlipDraft;
  draftGuide: RunGuideDraft;
  draftLimits: LimitDraft;
  cooling?: CoolingDraft;
  clouds?: boolean;
}

export function stepOf(step: StepDraft): ExposureStep {
  return {
    ...(step.type === 'flat' && step.flat && { auto_flat: flatOf(step.flat) }),
    ...(step.settings && { settings: step.settings }),
    filter: step.filter || null,
    seconds: Number(step.seconds),
    image_type: step.type,
    count: Number(step.count),
  };
}

export type RunDrafts = Map<string, { previous?: number; draft: Draft }>;
export const DraftContext = createContext<[RunDrafts, Dispatch<SetStateAction<RunDrafts>>] | null>(null);

export function useSavedDraft(camera: string, last?: ExposureRun) {
  const saved = useContext(DraftContext)?.[0].get(camera);
  return saved?.previous === last?.started_at_ms ? saved?.draft : undefined;
}

/** Keep edits while visiting Setup or another camera. A newer run replaces them. */
export function useRunDraft(camera: string, last: ExposureRun | undefined, initial: Draft) {
  const context = useContext(DraftContext);
  const draft = useSavedDraft(camera, last) ?? initial;
  if (!context) throw new Error('Run drafts need a DraftContext');
  const [, setDrafts] = context;
  const previous = last?.started_at_ms;
  const update = (changes: Partial<Draft>) => {
    setDrafts((all) => new Map(all).set(camera, { previous, draft: { ...draft, ...changes } }));
  };
  return [draft, update] as const;
}
