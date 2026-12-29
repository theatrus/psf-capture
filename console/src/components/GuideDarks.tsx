import { useState } from 'react';
import { editGuideDarks, guideDarkUrl } from '../api/client';
import type { DeviceSummary, GuideDark, GuideDarkMode } from '../api/types';
import { useRig } from '../hooks/useRig';
import { useSend } from '../hooks/useSend';

type Exposure = { seconds: number; onUse: (seconds: number) => void };

function Master({ item, disabled, seconds, onUse }: Exposure & { item: GuideDark; disabled: boolean }) {
  const [preview, setPreview] = useState(false);
  const [failed, setFailed] = useState(false);
  const [removing, setRemoving] = useState(false);
  const { sending, error, send } = useSend();
  const { id, frames, exposure_ms, settings, temperature_c, gain, offset } = item;
  const facts = [item.model, `${item.width} × ${item.height}`,
    settings?.bin && `Bin ${settings.bin}`, settings?.readout_mode != null && `Mode ${settings.readout_mode}`,
    gain !== null && `Gain ${gain}`, offset !== null && `Offset ${offset}`,
    temperature_c !== null && `${temperature_c.toFixed(1)} °C`].filter(Boolean);
  return (
    <section className="guide-master" aria-label="Master dark">
      <div className="star-title"><strong>{frames} × {exposure_ms / 1000} s</strong><span>{new Date(id).toLocaleString()}</span></div>
      <p className="muted">{facts.join(' · ')}</p>
      <p>{item.hot} hot · {item.cold} cold · {item.median.toLocaleString()} ADU median</p>
      {item.problem && <p className="attention">{item.problem}</p>}
      <div className="row">
        <button type="button" aria-expanded={preview} disabled={!!item.problem}
          onClick={() => { setFailed(false); setPreview(!preview); }}>
          {preview ? 'Hide preview' : 'Preview'}
        </button>
        {Math.round(seconds * 1000) !== exposure_ms && (
          <button type="button" disabled={disabled} onClick={() => onUse(exposure_ms / 1000)}>Use {exposure_ms / 1000} s</button>
        )}
      </div>
      {preview && (failed ? <p role="alert" className="attention">Check dark file</p> : (
        <img alt="Master dark preview" src={guideDarkUrl(id)} onError={() => setFailed(true)}
          width={item.width} height={item.height} />
      ))}
      {removing ? (
        <div className="row">
          <span>Delete dark?</span>
          <button type="button" onClick={() => setRemoving(false)}>Keep</button>
          <button type="button" className="abort-button" disabled={sending || disabled}
            onClick={() => void send(() => editGuideDarks({ action: 'discard', id }))}>Delete</button>
        </div>
      ) : (
        <div className="row">
          <label>Correction
            <select value={item.mode} disabled={disabled || sending}
              onChange={e => void send(() => editGuideDarks({ action: 'select', id, mode: e.target.value as GuideDarkMode }))}>
              <option value="off">Off</option>
              <option value="dark">Dark</option>
              <option value="defects">Defects</option>
            </select>
          </label>
          <button type="button" disabled={disabled || sending} onClick={() => setRemoving(true)}>Remove</button>
        </div>
      )}
      {error && <p className="command-error" role="alert">{error}</p>}
    </section>
  );
}

export default function GuideDarks({ camera, seconds, busy, onUse }: Exposure & {
  camera: DeviceSummary; busy: boolean;
}) {
  const { guideDarks, link } = useRig();
  const { items, job, problem } = guideDarks;
  const own = job?.camera === camera.id ? job : null;
  const [open, setOpen] = useState(!!own?.active);
  const [count, setCount] = useState('8');
  const [confirmed, setConfirmed] = useState<number | null>(null);
  const covered = confirmed === seconds;
  if (confirmed !== null && !covered) setConfirmed(null);
  const frames = Number(count);
  const { sending, error, send } = useSend();
  const canBuild = !busy && !job?.active && !problem && covered && Number.isInteger(frames) && frames >= 2 &&
    frames <= 64 && seconds >= 0.001 && seconds <= 60;
  const masters = items.filter(item => item.camera === camera.id);
  const status = own?.active ? `${own.done} of ${own.total}` : masters.length ? String(masters.length) : '';
  const build = async () => {
    if (!canBuild || sending) return;
    await editGuideDarks({ action: 'build', camera: camera.id, seconds, frames, covered });
    setConfirmed(null);
  };
  return (
    <details className={own?.active ? 'panel guide-darks building' : 'panel guide-darks'} open={open || !!own?.active}
      onToggle={e => setOpen(e.currentTarget.open)}>
      <summary onClick={e => { if (own?.active) e.preventDefault(); }}>Guide darks{status && ` · ${status}`}{problem && ' · Check files'}</summary>
      <div className="controls">
        {own?.active ? (
          <>
            <div className="star-title"><strong>{own.stopping ? 'Stopping' : own.done === own.total ? 'Stacking' : 'Taking darks'}</strong>
              <span>{own.exposure_ms / 1000} s · {camera.name}</span></div>
            <progress aria-label="Darks taken" max={own.total} value={own.done} />
            <button type="button" disabled={sending || own.stopping || link !== 'live'}
              onClick={() => void send(() => editGuideDarks({ action: 'cancel', id: own.id }))}>Cancel darks</button>
          </>
        ) : (
          <>
            <div className="row">
              <label>Dark frames
                <input type="number" min={2} max={64} step={1} inputMode="numeric" value={count} onChange={e => setCount(e.target.value)} />
              </label>
              <button type="button" disabled={sending || !canBuild} onClick={() => void send(build)}>Build dark</button>
            </div>
            <label className="check">
              <input type="checkbox" checked={covered} onChange={e => setConfirmed(e.target.checked ? seconds : null)} />
              Camera covered
            </label>
            <p className="muted">{camera.name} · {seconds} s</p>
            {(!Number.isInteger(frames) || frames < 2 || frames > 64) && <p className="attention">Use 2–64 frames</p>}
            {!(seconds >= .001 && seconds <= 60) && <p className="attention">Set 0.001–60 s</p>}
            {own && <p className={own.problem ? 'attention' : 'muted'}>
              {own.problem ?? (own.stopping ? 'Cancelled' : 'Dark ready')} · Uncover camera
            </p>}
          </>
        )}
        {(error || problem) && <p className="command-error" role="alert">{error || problem}</p>}
        {masters.length > 0 && <p className="muted">Applies on the next matching guide session.</p>}
        {masters.map(item => <Master key={item.id} item={item} seconds={seconds} onUse={value => { setConfirmed(null); onUse(value); }}
          disabled={!!job?.active || link !== 'live'} />)}
      </div>
    </details>
  );
}
