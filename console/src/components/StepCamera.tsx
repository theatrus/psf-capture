import type { CameraState, ExposureSettings, Region } from '../api/types';
import { cameraProblem, cameraSummary, regionLimits } from '../cameraModes';

type Props = {
  camera?: CameraState;
  settings?: ExposureSettings;
  change: (settings?: ExposureSettings) => void;
};

export default function StepCamera({ camera, settings, change }: Props) {
  const modes = camera?.modes;
  if (!settings && (!camera || (!camera.gain && !camera.offset && !modes?.region
    && modes?.bins.length === 1 && modes.readout_modes.length === 1))) return null;
  const s = settings ?? {};
  const set = (patch: ExposureSettings) => {
    const next = { ...s, ...patch };
    change(Object.values(next).some(v => v != null) ? next : undefined);
  };
  const bin = s.bin ?? modes?.bins[0] ?? 1;
  const limits = camera && regionLimits(camera, bin);
  const region = s.region;
  const problem = cameraProblem(camera, settings);
  const cropField = (key: keyof Region, label: string, min: number, max: number, step: number) =>
    region && <label key={key}>{label}
      <input type="number" min={min} max={max} step={step} inputMode="numeric"
        required value={Number.isNaN(region[key]) ? '' : region[key]}
        onChange={event => set({ region: { ...region, [key]: event.target.valueAsNumber } })} />
    </label>;
  return (
    <details className="step-camera">
      <summary>Camera{settings && <span className="muted">{cameraSummary(settings)}</span>}</summary>
      <div className="camera-grid">
        {(['gain', 'offset'] as const).map(key => {
          const control = camera?.[key];
          return control && <label key={key}>{key === 'gain' ? 'Gain' : 'Offset'}
            <input type="number" inputMode="numeric" min={control.min} max={control.max}
              placeholder={String(control.value)} value={s[key] ?? ''}
              onChange={e => set({ [key]: e.target.value === '' ? undefined : e.target.valueAsNumber })} />
          </label>;
        })}
        {modes && modes.bins.length > 1 && <label>Binning
          <select value={s.bin ?? ''} onChange={e => set({ bin: Number(e.target.value) || undefined })}>
            <option value="">Default ({modes.bins[0]}×{modes.bins[0]})</option>
            {modes.bins.map(n => <option key={n} value={n}>{n}×{n}</option>)}
          </select>
        </label>}
        {modes && modes.readout_modes.length > 1 && <label>Readout
          <select value={s.readout_mode ?? ''}
            onChange={e => set({ readout_mode: e.target.value ? Number(e.target.value) : undefined })}>
            <option value="">Default ({modes.readout_modes[0]})</option>
            {modes.readout_modes.map(n => <option key={n} value={n}>Mode {n}</option>)}
          </select>
        </label>}
      </div>
      <div className="row">
        {limits && <label className="check">
          <input type="checkbox" checked={!!region} onChange={e => set({ region: e.target.checked ? limits.full : undefined })} />
          Crop
        </label>}
        {settings && <button type="button" onClick={() => change()}>Use defaults</button>}
      </div>
      {region && limits && <>
        <p className="muted">{limits.width} × {limits.height} px
          {(limits.dx > 1 || limits.dy > 1) && <> · Align {limits.dx} × {limits.dy}</>}
        </p>
        <div className="camera-grid">
          {cropField('x', 'Left', 0, limits.width - limits.minW, limits.stepX)}
          {cropField('y', 'Top', 0, limits.height - limits.minH, limits.stepY)}
          {cropField('width', 'Width', limits.minW, limits.width - region.x, limits.dx)}
          {cropField('height', 'Height', limits.minH, limits.height - region.y, limits.dy)}
        </div>
      </>}
      {problem && <p className="command-error" role="alert">{problem}</p>}
    </details>
  );
}
