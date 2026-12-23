import type { DeviceSummary } from '../api/types';
import { guidedBy, type GuideDraft } from '../guide';

/** What guiding needs to know, for a guiding or a run's form. */
export default function GuideFields({
  draft,
  cameras,
  onChange,
}: {
  draft: GuideDraft;
  cameras: DeviceSummary[];
  onChange: (draft: GuideDraft) => void;
}) {
  const number = (label: string, field: keyof GuideDraft, title?: string) => (
    <label title={title}>
      {label}
      <input
        type="number"
        inputMode="decimal"
        step="any"
        value={draft[field]}
        onChange={(e) => onChange({ ...draft, [field]: e.target.value })}
      />
    </label>
  );
  return (
    <>
      <div className="row">
        <label>
          Guide camera
          <select
            value={draft.camera}
            onChange={(e) => onChange(guidedBy(draft, cameras.find((c) => c.id === e.target.value)!))}
          >
            {cameras.map((c) => (
              <option key={c.id} value={c.id}>
                {c.name}
              </option>
            ))}
          </select>
        </label>
        {number('Guide exposure, s', 'seconds')}
        {number('Scale, ″/px', 'scale', 'Of the guide camera. Solving one of its frames tells it.')}
      </div>
      <details className="guide-settling">
        <summary>
          Settled within {draft.settlePixels} px for {draft.settleSeconds} s
        </summary>
        <div className="row">
          {number('Within, px', 'settlePixels')}
          {number('For, s', 'settleSeconds')}
          {number('Wait at most, s', 'settleWithin')}
        </div>
      </details>
      {!draft.scale && (
        <p className="muted">
          Without the scale, guiding starts from PHD2’s defaults and shows its errors in pixels. Taking a light with the
          guide camera finds it, if that is solved.
        </p>
      )}
    </>
  );
}
