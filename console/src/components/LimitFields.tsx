import type { LimitDraft } from '../limits';

export default function LimitFields({ draft, site, center, onChange }: {
  draft: LimitDraft;
  site: boolean;
  center: boolean;
  onChange: (draft: LimitDraft) => void;
}) {
  const { stop, altitude, dawn } = draft;
  return (
    <details className="library">
      <summary>Stop when{(stop || altitude || dawn) && ' · Set'}</summary>
      <div className="controls">
        <label>
          Stop time (local)
          <input type="datetime-local" step="1" value={stop}
            onChange={e => onChange({ ...draft, stop: e.target.value })} />
        </label>
        {((site && center) || altitude) && (
          <label>
            Min altitude (°)
            <input type="number" inputMode="decimal" min={0} max={90} step="any" value={altitude}
              onChange={e => onChange({ ...draft, altitude: e.target.value })} />
          </label>
        )}
        {(site || dawn) && (
          <label className="check">
            <input type="checkbox" checked={dawn} onChange={e => onChange({ ...draft, dawn: e.target.checked })} />
            Dawn (−12°)
          </label>
        )}
        {!site && <p className="muted">Set a site for dawn and altitude.</p>}
        {(stop || altitude || dawn) && (
          <button type="button" onClick={() => onChange({ stop: '', altitude: '', dawn: false })}>Clear limits</button>
        )}
      </div>
    </details>
  );
}
