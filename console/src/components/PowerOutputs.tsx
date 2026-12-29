import { useEffect, useRef } from 'react';
import { useSearchParams } from 'react-router-dom';
import type { PowerOutput, Setup } from '../api/types';
import { useRig } from '../hooks/useRig';
import { powerDriver, type SetupDraft } from '../setup';

function matches(setup: Setup, power: SetupDraft['power'], simulate: boolean) {
  const saved = setup.power?.driver;
  if (!saved || simulate !== setup.simulate) return false;
  try {
    const d = powerDriver(power, simulate);
    if (d.via === 'ascom') return saved.via === d.via && saved.device.prog_id === d.device.prog_id && saved.device.bits === d.device.bits;
    if (d.via === 'alpaca') return saved.via === d.via && saved.device.address === d.device.address && saved.device.number === d.device.number;
    return saved.via === 'simulator';
  } catch {
    return false;
  }
}

export default function PowerOutputs({ setup, simulate, power, change }: {
  setup: Setup;
  simulate: boolean;
  power: SetupDraft['power'];
  change: (outputs: PowerOutput[]) => void;
}) {
  const { devices, link } = useRig();
  const [params] = useSearchParams();
  const hint = useRef<HTMLParagraphElement>(null);
  useEffect(() => {
    if (params.get('edit') === 'power') hint.current?.scrollIntoView?.({ block: 'center' });
  }, [params]);
  const device = devices.find(d => d.class === 'switch');
  const state = link === 'live' && device?.connection.state === 'connected' && device.state?.class === 'switch'
    && matches(setup, power, simulate) ? device.state : null;
  const outputs = state?.channels.filter(c => c.writable && c.enabled !== null)
    .map(({ name, id }) => ({ name, id, device: state.name })) ?? [];
  const same = (a: PowerOutput, b: PowerOutput) => a.id === b.id && a.name === b.name && a.device === b.device;
  const stale = power.outputs.filter(c => !outputs.some(o => same(c, o)));
  return (
    <>
      <p className="muted" ref={hint}>{!state ? 'Save & connect to inspect outputs.' :
        !outputs.length ? 'No on/off outputs' : 'Allow auxiliary loads only. Keep critical equipment separate.'}</p>
      {state && <strong>{state.name}</strong>}
      {[...stale, ...outputs].map(c => {
        const allowed = power.outputs.some(o => same(c, o));
        const unavailable = stale.includes(c);
        const remaining = power.outputs.filter(o => o.id !== c.id);
        return (
          <label key={JSON.stringify([c.device, c.id, c.name])} className="check">
            <input type="checkbox" checked={allowed}
              onChange={e => change(e.target.checked ? [...remaining.filter(o => o.device === c.device), c] : remaining)} />
            {unavailable ? 'Unavailable · ' + c.device : 'Allow'} · #{c.id} {c.name}
          </label>
        );
      })}
    </>
  );
}
