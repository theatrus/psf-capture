import { useRef, useState } from 'react';
import { ChevronDown } from 'lucide-react';
import { releaseDevice, reserveDevice } from '../api/client';
import type { DeviceSummary } from '../api/types';
import { actorName, words } from '../format';
import { useMayOperate, useRig } from '../hooks/useRig';
import { useSend } from '../hooks/useSend';
import { owns } from '../reservations';
import { deviceName } from '../rig';
import { Remaining, TimedControl } from './TimedControl';

function label(d: DeviceSummary) {
  return d.backend === 'simulator' ? words(deviceName(d).replace(/^Simulated /, '')) : deviceName(d);
}

/** Keep the release controls reachable above a long preview on a phone. */
export function ReservationLink({ device }: { device: DeviceSummary }) {
  const { session } = useRig();
  const hold = device.reservation;
  if (!hold) return null;
  const state = !hold.ready ? 'Waiting' : owns(session, hold) ? 'Ready' : 'Reserved';
  return (
    <button type="button" className="run-next run-access" aria-label="Review reservation" onClick={() => {
      const section = document.getElementById('run-access');
      section?.focus({ preventScroll: true });
      section?.scrollIntoView({ block: 'center' });
    }}>
      <span>{state} · <Remaining hold={hold} /></span>
      <strong>{label(device)} <ChevronDown size={16} aria-hidden="true" /></strong>
    </button>
  );
}

/** The Run sidebar includes both optical paths. A device card has one. */
export default function DeviceAccess({ devices, single = false, offer = true }: {
  devices: DeviceSummary[]; single?: boolean; offer?: boolean;
}) {
  const { session, link } = useRig();
  const mayOperate = useMayOperate();
  const { sending, error, send } = useSend();
  const editor = useRef<HTMLDetailsElement>(null);
  const [choice, choose] = useState('');
  const available = devices.filter(d => !d.reservation);
  const selected = choice && !single ? available.find(d => d.id === choice) : available[0];
  const canReserve = offer && available.length > 0 && mayOperate;
  const disabled = sending || link !== 'live';
  if (!canReserve && !devices.some(d => d.reservation)) return null;
  return (
    <section className="device-access controls" aria-label="Device access"
      id={single ? undefined : 'run-access'} tabIndex={-1}>
      {devices.map(d => {
        const r = d.reservation;
        if (!r) return null;
        const mine = mayOperate && owns(session, r);
        return (
          <div className="paused-rule" key={r.id}>
            <div>
              <strong>{!single && label(d) + ' · '}{!r.ready ? 'Waiting' : mine ? 'Ready' : 'Reserved'}</strong>
              <p><Remaining hold={r} /> · {actorName(r.actor)}</p>
              {r.reason && <p>{r.reason}</p>}
            </div>
            {mine && <button type="button" disabled={disabled} aria-label={'Release ' + label(d)}
              onClick={() => void send(() => releaseDevice({ device: d.id, id: r.id }))}>Release</button>}
          </div>
        );
      })}
      {error && <p role="alert" className="command-error">{error}</p>}
      {canReserve && (
        <details ref={editor}>
          <summary>Reserve device</summary>
          <p className="muted">Pauses runs using this device.</p>
          <TimedControl action="Reserve" disabled={disabled || !selected} onSend={async timing => {
            if (!selected) return;
            await reserveDevice({ device: selected.id, ...timing });
            choose('');
            if (editor.current) editor.current.open = false;
          }}>
            {!single && <label>Device
              <select value={selected?.id ?? ''} onChange={e => choose(e.target.value)}>
                {!selected && <option disabled value="">Select device</option>}
                {available.map(d => <option key={d.id} value={d.id}>{label(d)}</option>)}
              </select>
            </label>}
          </TimedControl>
        </details>
      )}
    </section>
  );
}
