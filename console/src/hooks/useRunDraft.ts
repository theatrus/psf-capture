import { createContext, useContext, type Dispatch, type SetStateAction } from 'react';
import type { ExposureRun, ExposureStep, ImageType } from '../api/types';
import type { FlipDraft } from '../flip';
import type { RunGuideDraft } from '../guide';
import type { TargetDraft } from '../target';

interface StepDraft {
  key: number;
  filter: string;
  seconds: string;
  type: ImageType;
  count: string;
}

export const stepDraft = (key: number, step?: ExposureStep): StepDraft => ({
  key,
  filter: step?.filter ?? '',
  seconds: String(step?.seconds ?? 60),
  type: step?.image_type ?? 'light',
  count: String(step?.count ?? 10),
});

interface Draft {
  steps: StepDraft[];
  rounds: string;
  center: boolean;
  draftTarget: TargetDraft;
  draftFlip: FlipDraft;
  draftGuide: RunGuideDraft;
}

export type RunDrafts = Map<string, { previous?: number; draft: Draft }>;
export const DraftContext = createContext<[RunDrafts, Dispatch<SetStateAction<RunDrafts>>] | null>(null);

/** Keep edits while visiting Setup or another camera. A newer run replaces them. */
export function useRunDraft(camera: string, last: ExposureRun | undefined, initial: Draft) {
  const context = useContext(DraftContext);
  if (!context) throw new Error('Run drafts need a DraftContext');
  const [drafts, setDrafts] = context;
  const previous = last?.started_at_ms;
  const saved = drafts.get(camera);
  const draft = saved && saved.previous === previous ? saved.draft : initial;
  const update = (changes: Partial<Draft>) => {
    setDrafts((all) => new Map(all).set(camera, { previous, draft: { ...draft, ...changes } }));
  };
  return [draft, update] as const;
}
