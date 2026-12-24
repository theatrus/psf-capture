import type { FlipDraft } from '../flip';

/** Whether and when to flip the mount. */
export default function FlipFields({ draft, onChange }: { draft: FlipDraft; onChange: (draft: FlipDraft) => void }) {
  return (
    <>
      <label className="check">
        <input type="checkbox" checked={draft.flips} onChange={(e) => onChange({ ...draft, flips: e.target.checked })} />
        Flip the mount after the meridian
      </label>
      {draft.flips && (
        <div className="row">
          <label>
            Flip, min past it
            <input
              type="number"
              inputMode="decimal"
              step="any"
              value={draft.at}
              onChange={(e) => onChange({ ...draft, at: e.target.value })}
            />
          </label>
          <label>
            Track until, min past it
            <input
              type="number"
              step="any"
              placeholder="The flip"
              value={draft.trackUntil}
              onChange={(e) => onChange({ ...draft, trackUntil: e.target.value })}
            />
          </label>
        </div>
      )}
    </>
  );
}
