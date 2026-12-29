import type { CameraState } from '../api/types';
import { coolingOf, type CoolingDraft } from '../cooling';

export default function CoolingFields({ camera, draft, onChange }: {
  camera?: CameraState;
  draft?: CoolingDraft;
  onChange: (draft?: CoolingDraft) => void;
}) {
  const cooler = camera?.cooler;
  if (!cooler && !draft) return null;
  const field = (key: keyof CoolingDraft, label: string, min: number, max: number, step = 1) =>
    draft && <label>{label}
      <input type="number" min={min} max={max} step={step} value={draft[key]} required
        onChange={e => onChange({ ...draft, [key]: e.target.value })} />
    </label>;
  return (
    <>
      <label className="check">
        <input type="checkbox" checked={!!draft} onChange={e => onChange(e.target.checked && cooler ? {
          target: String(cooler.target_c ?? Math.min(cooler.max_c, Math.max(-10, cooler.min_c))),
          tolerance: '1', wait: '1200', settle: '10',
        } : undefined)} />
        Cool sensor
        {draft && camera?.temperature_c != null && <span className="muted">{camera.temperature_c.toFixed(1)} °C</span>}
      </label>
      {draft && cooler && <div className="camera-grid">
        {field('target', 'Target (°C)', cooler.min_c, cooler.max_c)}
        {field('tolerance', 'Tolerance (°C)', 0.1, 10, 0.1)}
        {field('settle', 'Settle (s)', 0, 7199)}
        {field('wait', 'Timeout (s)', 1, 7200)}
      </div>}
      {draft && !coolingOf(draft, cooler ?? null) &&
        <p className="command-error" role="alert">{cooler ? 'Check cooling limits' : 'Cooler unavailable'}</p>}
    </>
  );
}
