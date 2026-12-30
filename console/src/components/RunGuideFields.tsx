import type { DeviceSummary } from '../api/types';
import type { RunGuideDraft } from '../guide';
import GuideFields from './GuideFields';

/** Whether and how to guide lights, and to dither between them. */
export default function RunGuideFields({
  draft,
  cameras,
  moving,
  pulse,
  onChange,
}: {
  draft: RunGuideDraft;
  cameras: DeviceSummary[];
  moving?: boolean;
  pulse: boolean;
  onChange: (draft: RunGuideDraft) => void;
}) {
  const change = (to: Partial<RunGuideDraft>) => onChange({ ...draft, ...to });
  return (
    <>
      {(cameras.length > 0 || draft.guides) && (
        <label className="check">
          <input type="checkbox" checked={draft.guides} onChange={e => change({ guides: e.target.checked, mount: false, followTarget: false })} />
          Guide lights
        </label>
      )}
      {!draft.guides && (pulse || draft.mount) && (
        <label className="check">
          <input type="checkbox" checked={!!draft.mount} onChange={e => change({ mount: e.target.checked })} />
          Mount dither
        </label>
      )}
      {draft.mount && (
        <div className="run-target controls">
          <div className="row equal-fields">
            <label>
              Every (lights)
              <input type="number" min="1" max="4294967295" inputMode="numeric" value={draft.every}
                onChange={e => change({ every: e.target.value })} />
            </label>
            <label>
              Radius (ms)
              <input type="number" min="1" max="1500" inputMode="numeric" value={draft.radius ?? '250'}
                onChange={e => change({ radius: e.target.value })} />
            </label>
            <label>
              Settle (s)
              <input type="number" min="0.1" max="60" step="any" inputMode="decimal" value={draft.settle ?? '2'}
                onChange={e => change({ settle: e.target.value })} />
            </label>
          </div>
          <label className="check">
            <input type="checkbox" checked={!!draft.raOnly} onChange={e => change({ raOnly: e.target.checked })} />
            RA only
          </label>
          <p className="muted">Timed pulses. Allow up to twice the radius per axis.</p>
        </div>
      )}
      {draft.guides && (
        <div className="run-target controls">
          <GuideFields draft={draft.guide} cameras={cameras} requireScale={draft.followTarget} onChange={(guide) => change({ guide })} />
          {moving && <label className="check">
            <input type="checkbox" checked={!!draft.followTarget} onChange={e => change({ followTarget: e.target.checked })} />
            Follow target
          </label>}
          {draft.followTarget && !Number(draft.guide.scale) && <p className="attention">Set guide scale</p>}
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
