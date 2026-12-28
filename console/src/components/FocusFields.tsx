import type { useFocusSettings } from '../hooks/useFocusSettings';

export default function FocusFields({ settings, compact = false }: {
  settings: ReturnType<typeof useFocusSettings>;
  compact?: boolean;
}) {
  const { fields, change, maxStep, problem } = settings;
  return (
    <>
      <div className="row equal-fields">
        <label>
          {compact ? 'AF seconds' : 'Seconds'}
          <input type="number" inputMode="decimal" step="any" max={60} value={fields.seconds}
            onChange={(e) => change({ seconds: e.target.value })} />
        </label>
        <label>
          Step size
          <input type="number" inputMode="numeric" min={1} max={maxStep} value={fields.step}
            onChange={(e) => change({ step: e.target.value })} />
        </label>
        <label>
          Points/side
          <input type="number" inputMode="numeric" min={3} max={10} value={fields.side}
            onChange={(e) => change({ side: e.target.value })} />
        </label>
      </div>
      <label className="check">
        <input type="checkbox" checked={fields.save} onChange={(e) => change({ save: e.target.checked })} />
        Save frames
      </label>
      {problem && <p className="command-error" role="alert">{problem}</p>}
    </>
  );
}
