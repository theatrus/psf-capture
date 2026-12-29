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
        Guide lights
      </label>
      {draft.guides && (
        <div className="run-target controls">
          <GuideFields draft={draft.guide} cameras={cameras} onChange={(guide) => change({ guide })} />
          <details className="guide-settling">
            <summary>Star loss · {draft.interrupt ? 'Retry light' : 'Finish light'}</summary>
            <div className="row equal-fields">
              <label>
                On loss
                <select value={draft.interrupt ? 'retry' : 'finish'} onChange={(e) => change({ interrupt: e.target.value === 'retry' })}>
                  <option value="finish">Finish light</option>
                  <option value="retry">Retry light</option>
                </select>
              </label>
              <label>
                Grace (s)
                <input type="number" min="0" max="3600" step="any" inputMode="decimal" value={draft.grace ?? '30'}
                  onChange={(e) => change({ grace: e.target.value })} />
              </label>
              <label>
                Guide retries
                <input type="number" min="0" max="5" inputMode="numeric" value={draft.retries ?? '2'}
                  onChange={(e) => change({ retries: e.target.value })} />
              </label>
            </div>
            <p className="muted">{draft.interrupt ? 'Interrupt after grace. ' : ''}Pause if guiding fails.</p>
          </details>
          <label className="check">
            <input type="checkbox" checked={draft.dithers} onChange={(e) => change({ dithers: e.target.checked })} />
            Dither
          </label>
          {draft.dithers && (
            <div className="row">
              <label>
                Every (lights)
                <input
                  type="number"
                  inputMode="numeric"
                  value={draft.every}
                  onChange={(e) => change({ every: e.target.value })}
                />
              </label>
              <label>
                Max (guide px)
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
