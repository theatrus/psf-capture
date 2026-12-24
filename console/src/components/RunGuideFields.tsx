import type { DeviceSummary } from '../api/types';
import type { RunGuideDraft } from '../guide';
import GuideFields from './GuideFields';

/** Whether and how to guide lights, and to dither between them. */
export default function RunGuideFields({
  draft,
  cameras,
  onChange,
}: {
  draft: RunGuideDraft;
  cameras: DeviceSummary[];
  onChange: (draft: RunGuideDraft) => void;
}) {
  const change = (to: Partial<RunGuideDraft>) => onChange({ ...draft, ...to });
  return (
    <>
      <label className="check">
        <input type="checkbox" checked={draft.guides} onChange={(e) => change({ guides: e.target.checked })} />
        Guide the lights
      </label>
      {draft.guides && (
        <div className="run-target controls">
          <GuideFields draft={draft.guide} cameras={cameras} onChange={(guide) => change({ guide })} />
          <label className="check">
            <input type="checkbox" checked={draft.dithers} onChange={(e) => change({ dithers: e.target.checked })} />
            Dither between lights
          </label>
          {draft.dithers && (
            <div className="row">
              <label>
                After every, lights
                <input
                  type="number"
                  inputMode="numeric"
                  value={draft.every}
                  onChange={(e) => change({ every: e.target.value })}
                />
              </label>
              <label>
                Up to, guide px
                <input
                  type="number"
                  inputMode="decimal"
                  step="any"
                  value={draft.pixels}
                  onChange={(e) => change({ pixels: e.target.value })}
                />
              </label>
            </div>
          )}
        </div>
      )}
    </>
  );
}
