import { flatDraft, type FlatDraft } from '../flats';
import type { StepDraft } from '../hooks/useRunDraft';

export default function StepFlat({ step, change, rotator }: {
  step: StepDraft;
  change: (update: Partial<StepDraft>) => void;
  rotator: boolean;
}) {
  const flat = step.flat;
  const field = (key: Exclude<keyof FlatDraft, 'source'>, name: string, unit: string, min: number, max: number) =>
    flat && <label>{name} ({unit})
      <input type="number" inputMode="decimal" min={min} max={max}
        placeholder={key === 'rotation' ? 'Current' : undefined}
        step={key === 'target' ? 1 : 'any'} value={flat[key]}
        onChange={e => change({ flat: { ...flat, [key]: e.target.value } })} />
    </label>;
  return (
    <div className="step-camera camera-grid">
      <label>Flat source
        <select value={flat?.source ?? 'fixed'} onChange={e => {
          const value = e.target.value;
          if (value === 'fixed') change({ flat: undefined });
          else change({
            flat: { ...(flat ?? flatDraft()), source: value as FlatDraft['source'] },
            ...(!flat && (Number(step.seconds) > 30 || Number(step.seconds) < 0.01) && { seconds: '1' }),
          });
        }}>
          <option value="fixed">Fixed</option>
          <option value="panel">Panel</option>
          <option value="twilight">Twilight</option>
        </select>
      </label>
      {field('target', 'Target', 'ADU', 1000, 60000)}
      {field('min', 'Min', 's', 0, 3600)}
      {field('max', 'Max', 's', 0, 3600)}
      {field('tolerance', 'Tolerance', '%', 1, 20)}
      {(rotator || flat?.rotation) && field('rotation', 'Mechanical', '°', 0, 360)}
    </div>
  );
}
