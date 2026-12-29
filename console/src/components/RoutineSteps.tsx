import { ArrowDown, ArrowUp, Plus, Trash2 } from 'lucide-react';
import type { AutofocusRequest, Routine, RoutineHook, RoutineStep } from '../api/types';
import { useFocusSettings } from '../hooks/useFocusSettings';
import { useRig } from '../hooks/useRig';
import { hooks, operations } from '../routines';

const groups: [string, RoutineHook[]][] = [
  ['Run', ['session_start', 'after_each_exposure', 'session_end']],
  ['Guard', ['before_new_target', 'after_new_target', 'after_target_complete', 'after_each_target', 'before_wait', 'after_wait']],
  ['Safety', ['unsafe', 'safe']],
];

export function Boundaries({ value, change }: { value: RoutineHook[]; change: (input: RoutineHook[]) => void }) {
  return (
    <details className="routine-boundaries">
      <summary>When <span className="muted">{value.map(k => hooks[k]).join(' · ') || 'Manual only'}</span></summary>
      {groups.map(([group, list]) => (
        <fieldset key={group}>
          <legend>{group}</legend>
          {list.map(h => <label key={h} className="check">
            <input type="checkbox" checked={value.includes(h)}
              onChange={e => change(e.target.checked ? [...value, h] : value.filter(k => k !== h))} />
            {hooks[h]}
          </label>)}
        </fieldset>
      ))}
      <button type="button" onClick={() => change([])} disabled={!value.length}>Manual only</button>
    </details>
  );
}

function initial(op: RoutineStep['op'], request: AutofocusRequest): RoutineStep {
  switch (op) {
    case 'autofocus': return { op, request };
    case 'check_device': return { op, device: request.camera };
    case 'cool': return { op, policy: { target_c: -10, tolerance_c: 1, within_seconds: 900, settle_seconds: 30 } };
    case 'dither': return { op, pixels: 3 };
    case 'note': return { op, text: '' };
    case 'wait': return { op, seconds: 10 };
    case 'check_tracking': return { op };
    case 'snapshot': return { op };
  }
}

function Amount({ label, value, min, max, decimal, change }: {
  label: string; value: number; min: number; max: number; decimal?: boolean; change: (v: number) => void;
}) {
  return <label>{label}
    <input type="number" required step={decimal ? 'any' : 1} inputMode={decimal ? 'decimal' : undefined}
      min={min} max={max} value={Number.isFinite(value) ? value : ''} onChange={e => change(e.currentTarget.valueAsNumber)} />
  </label>;
}

function Inputs({ s, set }: { s: RoutineStep; set: (next: RoutineStep) => void }) {
  const { devices } = useRig();
  switch (s.op) {
    case 'note':
      return <label>Text<input type="text" required maxLength={160} value={s.text}
        onChange={e => set({ ...s, text: e.target.value })} /></label>;
    case 'check_device':
      return <label>Device<select value={s.device} onChange={e => set({ ...s, device: e.target.value })}>
        {!devices.some(d => d.id === s.device) && <option value={s.device}>{s.device} · Missing</option>}
        {devices.map(d => <option key={d.id} value={d.id}>{d.name} · {d.id}</option>)}
      </select></label>;
    case 'wait':
      return <Amount label="Wait (s)" value={s.seconds} min={1} max={300} change={seconds => set({ ...s, seconds })} />;
    case 'dither':
      return <Amount label="Radius (px)" value={s.pixels} min={0.01} max={100} decimal change={pixels => set({ ...s, pixels })} />;
    case 'autofocus': {
      const r = s.request;
      const update = (patch: Partial<typeof r>) => set({ ...s, request: { ...r, ...patch } });
      return <div className="routine-inputs">
        <Amount label="Exposure (s)" min={0.001} max={60} decimal value={r.seconds} change={seconds => update({ seconds })} />
        <Amount label="Step size" min={1} max={2147483647} value={r.step} change={step => update({ step })} />
        <Amount label="Per side" min={3} max={10} value={r.side} change={side => update({ side })} />
        <label className="check"><input type="checkbox" checked={r.save} onChange={e => update({ save: e.target.checked })} />Save frames</label>
      </div>;
    }
    case 'cool': {
      const p = s.policy;
      const update = (patch: Partial<typeof p>) => set({ ...s, policy: { ...p, ...patch } });
      return <div className="routine-inputs">
        <Amount label="Target (°C)" min={-273} max={100} value={p.target_c} change={target_c => update({ target_c })} />
        <Amount label="Tolerance (°C)" min={0.1} max={10} decimal value={p.tolerance_c} change={tolerance_c => update({ tolerance_c })} />
        <Amount label="Settle (s)" min={0} max={7199} value={p.settle_seconds} change={settle_seconds => update({ settle_seconds })} />
        <Amount label="Timeout (s)" min={1} max={7200} value={p.within_seconds} change={within_seconds => update({ within_seconds })} />
      </div>;
    }
    default: return null;
  }
}

export default function RoutineSteps({ list, change }: { list: Routine; change: (steps: RoutineStep[]) => void }) {
  const { request } = useFocusSettings(list.camera);
  const { steps } = list;
  function move(from: number, to: number) {
    const next = [...steps];
    next.splice(to, 0, ...next.splice(from, 1));
    change(next);
  }
  return <>
    {steps.map((s, i) => {
      const set = (step: RoutineStep) => change(steps.map((old, n) => i === n ? step : old));
      return (
        <div className="routine-step" key={i} role="group" aria-label={'Step ' + (i + 1)}>
          <div className="routine-operation">
            <span>{i + 1}</span>
            <select aria-label={'Operation ' + (i + 1)} value={s.op}
              onChange={e => set(initial(e.target.value as RoutineStep['op'], request))}>
              {Object.entries(operations).map(([key, label]) => <option key={key} value={key}>{label}</option>)}
            </select>
            <button type="button" aria-label="Move up" disabled={i === 0} onClick={() => move(i, i - 1)}><ArrowUp size={16} /></button>
            <button type="button" aria-label="Move down" disabled={i === steps.length - 1} onClick={() => move(i, i + 1)}><ArrowDown size={16} /></button>
            <button type="button" aria-label="Remove step" disabled={steps.length === 1}
              onClick={() => change(steps.filter((_, n) => n !== i))}><Trash2 size={16} /></button>
          </div>
          <Inputs s={s} set={set} />
        </div>
      );
    })}
    <button type="button" disabled={steps.length >= 16} onClick={() => change([...steps, { op: 'snapshot' }])}>
      <Plus size={16} aria-hidden="true" />Add step
    </button>
  </>;
}
