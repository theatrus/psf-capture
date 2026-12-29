import { useState } from 'react';
import { discoverDrivers } from '../api/client';
import type { DeviceClass, FoundDriver } from '../api/types';
import { useSend } from '../hooks/useSend';
import { driverDraft, type DriverDraft } from '../setup';

interface Props {
  name: string;
  kind: DeviceClass;
  driver: DriverDraft;
  onChange: (driver: DriverDraft) => void;
  native?: string;
}

export default function DriverFields({ name, kind, driver, onChange, native }: Props) {
  const { send, error, sending } = useSend();
  const [matches, setMatches] = useState<FoundDriver[] | null>(null);
  const indi = driver.via === 'indi';
  const address = driver.address.trim();
  const change = (patch: Partial<DriverDraft>) => {
    setMatches(null);
    onChange({ ...driver, name: '', ...patch });
  };
  const find = () => void send(async () => {
    setMatches(null);
    const found = await discoverDrivers(indi ? { via: 'indi', address } : { via: 'alpaca', address: address || null });
    setMatches(found.filter((d) => d.class === kind));
  });
  return (
    <fieldset className="driver-fields" aria-label={`${name} connection`} disabled={sending}>
      <div className="driver-row">
        {native && <label>Driver
          <select aria-label={`${name} driver`} value={driver.via} onChange={(e) => change({ via: e.target.value as DriverDraft['via'], address: '', number: '0' })}>
            <option value="native">{native}</option>
            <option value="alpaca">Alpaca</option>
            <option value="indi">INDI</option>
          </select>
        </label>}
        {driver.via !== 'native' && <>
          <label className="driver-host">Address
            <input type="text" aria-label={`${name} address`} value={driver.address} autoComplete="off" spellCheck={false}
              placeholder={indi ? 'Host:7624' : 'Host and port'} onChange={(e) => change({ address: e.target.value })} />
          </label>
          {indi ? <label className="driver-host">Device
            <input type="text" aria-label={`${name} device`} value={driver.name} autoComplete="off" spellCheck={false}
              onChange={(e) => change({ name: e.target.value })} />
          </label> : <label className="driver-id">Device #
            <input type="number" aria-label={`${name} number`} value={driver.number} min={0} step={1}
              inputMode="numeric" onChange={(e) => change({ number: e.target.value })} />
          </label>}
          <button type="button" onClick={find} disabled={indi && !address}>
            {sending ? 'Scanning…' : indi || address ? 'Find' : 'Scan LAN'}
          </button>
        </>}
      </div>
      {driver.via !== 'native' && <>
        {!indi && driver.name && <span className="muted">{driver.name}</span>}
        {error && <p className="command-error" role="alert">{error}</p>}
        {matches && !matches.length && <span role="status">None found</span>}
        {matches?.map((m, i) => (
          <button className="driver-result" key={i} type="button"
            onClick={() => { onChange(driverDraft(m.driver, m.name)); setMatches(null); }}>
            <strong>{m.name}</strong>
            <span>{m.driver.via === 'indi' ? m.driver.address : `${m.driver.device.address} · #${m.driver.device.number}`}</span>
          </button>
        ))}
      </>}
    </fieldset>
  );
}
