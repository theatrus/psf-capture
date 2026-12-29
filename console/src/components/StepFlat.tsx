import { flatDraft, type FlatDraft } from '../flats';
import type { StepDraft } from '../hooks/useRunDraft';

export default function StepFlat({ step, change, rotator, maxLevel }: {
  step: StepDraft;
  change: (update: Partial<StepDraft>) => void;
  rotator: boolean;
  maxLevel?: number | null;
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
      {flat?.source === 'panel' && (!!maxLevel || !!flat.brightness) && (
        <label>Lamp{maxLevel ? ` · 1–${maxLevel}` : ''}
          <input type="number" min={1} max={maxLevel ?? undefined} step={1} inputMode="numeric" placeholder="Manual"
            value={flat.brightness ?? ''} onChange={e => change({ flat: { ...flat, brightness: e.target.value } })} />
        </label>
      )}
      {field('target', 'Target', 'ADU', 1000, 60000)}
      {field('min', 'Min', 's', 0, 3600)}
      {field('max', 'Max', 's', 0, 3600)}
      {field('tolerance', 'Tolerance', '%', 1, 20)}
      {(rotator || flat?.rotation) && field('rotation', 'Mechanical', '°', 0, 360)}
    </div>
  );
}
