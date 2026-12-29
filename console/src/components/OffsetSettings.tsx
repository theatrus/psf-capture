import { useState } from 'react';
import { setOffsets } from '../api/client';
import type { AutofocusRequest, FilterOffsets } from '../api/types';
import { useRig } from '../hooks/useRig';
import { useSend } from '../hooks/useSend';

interface Props {
  request: AutofocusRequest;
  active: boolean;
  complete: boolean;
}

export default function OffsetSettings(props: Props) {
  const { devices, offsets } = useRig();
  const camera = props.request.camera;
  const path = devices.find((d) => d.id === camera)?.looks_through;
  const wheel = devices.find((d) => d.class === 'filter_wheel' && path?.includes(d.id));
  const profile = offsets.find((p) => p.request.camera === camera);
  const state = wheel?.state;
  const slots = state?.class === 'filter_wheel' ? state.slots : [];
  if (slots.length < 2 && !profile) return null;
  const changed = !!profile && (wheel?.id !== profile.wheel || !path?.includes(profile.focuser)
    || slots.length !== profile.slots.length || profile.slots.some((name, i) => name !== slots[i]));
  const ready = !changed && state?.class === 'filter_wheel' && !state.moving && state.current !== null;
  return (
    <details className="panel library offsets" key={camera}>
      <summary>Filter offsets{profile && (profile.enabled ? ' · On' : ' · Off')}</summary>
      <Offsets {...props} key={JSON.stringify([profile?.reference, slots])}
        profile={profile} slots={slots} ready={ready} />
    </details>
  );
}

function Offsets({ request, active, complete, profile, slots, ready }: Props & {
  profile?: FilterOffsets;
  slots: string[];
  ready: boolean;
}) {
  const { sending, error, send } = useSend();
  const [reference, setReference] = useState(profile?.reference ?? 0);
  const [slot, setSlot] = useState(slots.findIndex((_, i) => i !== reference && !profile?.estimates.some((e) => e.slot === i)));
  const [pairs, setPairs] = useState(2);
  const [confirm, setConfirm] = useState(false);
  const next = slot >= 0 && slot !== reference ? slot : slots.findIndex((_, i) => i !== reference);
  const blocked = active || sending;
  const camera = request.camera;

  return (
    <div className="controls">
      {profile && (
        <>
          <div className="focus-table">
            <table aria-label="Filter offsets">
              <thead><tr><th>Filter</th><th>Steps</th><th>Scatter</th><th>Pairs</th></tr></thead>
              <tbody>
                {profile.slots.map((filter, i) => {
                  const estimate = profile.estimates.find((e) => e.slot === i);
                  return (
                    <tr key={i}>
                      <td>{filter}</td>
                      {i === profile.reference ? <td colSpan={3}>Reference</td> : <>
                        <td>{estimate?.steps ?? '—'}</td>
                        <td>{estimate?.scatter.toFixed(1) ?? '—'}</td>
                        <td>{estimate?.samples.length ?? '—'}</td>
                      </>}
                    </tr>
                  );
                })}
              </tbody>
            </table>
          </div>
          {profile.estimates.length + 1 < profile.slots.length && (
            <p className="muted">Offsets block unmeasured filters.</p>
          )}
          <div className="row">
            {confirm ? (
              <>
                <button type="button" disabled={blocked} onClick={() => void send(() => setOffsets({ action: 'clear', camera }))}>
                  Clear offsets
                </button>
                <button type="button" onClick={() => setConfirm(false)}>Keep</button>
              </>
            ) : (
              <>
                <button type="button" disabled={blocked || (!ready && !profile.enabled)}
                  onClick={() => void send(() => setOffsets({ action: 'enable', camera, enabled: !profile.enabled }))}>
                  {profile.enabled ? 'Disable' : 'Use offsets'}
                </button>
                <button type="button" disabled={blocked} onClick={() => setConfirm(true)}>Clear</button>
              </>
            )}
          </div>
        </>
      )}
      {ready && !confirm && !profile?.enabled && (
        <>
          <div className="row equal-fields">
            <label>Reference
              <select disabled={!!profile || blocked} value={reference} onChange={(e) => setReference(+e.target.value)}>
                {slots.map((name, i) => <option key={i} value={i}>{name}</option>)}
              </select>
            </label>
            <label>Filter
              <select value={next} disabled={blocked} onChange={(e) => setSlot(+e.target.value)}>
                {slots.map((name, i) => i !== reference && <option key={i} value={i}>{name}</option>)}
              </select>
            </label>
          </div>
          <div className="row">
            <label>Pairs
              <select disabled={blocked} value={pairs} onChange={(e) => setPairs(+e.target.value)}>
                {[2, 3, 4, 5].map((n) => <option key={n}>{n}</option>)}
              </select>
            </label>
            <button type="button" className="primary" disabled={!complete || blocked || next < 0}
              onClick={() => void send(() => setOffsets({ action: 'measure', request, reference, slot: next, pairs }))}>
              Measure
            </button>
          </div>
        </>
      )}
      {active && <p className="muted">Pause to edit.</p>}
      {!ready && <p className="muted">Check wheel and focuser.</p>}
      {error && <p role="alert" className="command-error">{error}</p>}
    </div>
  );
}
