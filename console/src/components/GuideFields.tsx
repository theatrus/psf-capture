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
      {field === 'seconds' ? 'Seconds' : label}
      <input
        aria-label={label}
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
      <div className="row guide-inputs">
        <label>
          Guide camera
          <select
            value={draft.camera}
            onChange={(e) => onChange(guidedBy(draft, cameras.find((c) => c.id === e.target.value)!))}
          >
            {draft.camera && !cameras.some(c => c.id === draft.camera) && (
              <option value={draft.camera} disabled>{draft.camera} · Missing</option>
            )}
            {cameras.map((c) => (
              <option key={c.id} value={c.id}>
                {c.name}
              </option>
            ))}
          </select>
        </label>
        <label>
          Path
          <select aria-label="Guide path" value={draft.path ?? 'scope'} onChange={(e) => onChange({
            ...draft, path: e.target.value === 'off_axis' ? 'off_axis' : 'scope',
          })}>
            <option value="scope">Guide scope</option>
            <option value="off_axis">Off-axis</option>
          </select>
        </label>
        {number('Guide exposure (s)', 'seconds')}
        {number('Scale (″/px)', 'scale', 'Solve a guide frame to measure scale.')}
      </div>
      {draft.path === 'off_axis' && <p className="muted">Guiding pauses during autofocus.</p>}
      <label className="guide-choice">
        Poor calibration
        <select value={draft.policy ?? 'warn'} onChange={e => onChange({
          ...draft, policy: e.target.value as GuideDraft['policy'],
        })}>
          <option value="warn">Warn</option>
          <option value="recalibrate">Retry once</option>
          <option value="hold">Hold</option>
        </select>
      </label>
      {draft.policy === 'recalibrate' && <p className="muted">Recalibrate once, then hold.</p>}
      <details className="guide-settling">
        <summary>
          Settling · {draft.settlePixels} px for {draft.settleSeconds} s
        </summary>
        <div className="row equal-fields">
          {number('Tolerance (px)', 'settlePixels')}
          {number('Duration (s)', 'settleSeconds')}
          {number('Timeout (s)', 'settleWithin')}
        </div>
      </details>
      {!draft.scale && (
        <p className="muted">
          Blank scale uses pixels.
        </p>
      )}
    </>
  );
}
