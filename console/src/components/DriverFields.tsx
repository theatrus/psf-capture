import { useState } from 'react';
import { discoverDrivers, driverDialog } from '../api/client';
import type { DeviceClass, DriverChoice, FoundDriver, SetupState } from '../api/types';
import { useSend } from '../hooks/useSend';
import { driverDraft, type DriverDraft } from '../setup';

interface Props {
  name: string;
  kind: DeviceClass;
  driver: DriverDraft;
  onChange: (driver: DriverDraft) => void;
  native?: string;
  state: SetupState;
}

function description(driver: DriverChoice) {
  switch (driver.via) {
    case 'indi': return driver.address;
    case 'ascom': return `${driver.device.prog_id} · ${driver.device.bits}-bit`;
    case 'alpaca': return `${driver.device.address} · #${driver.device.number}`;
  }
}

function Installed({ matches, onSelect }: { matches: FoundDriver[]; onSelect: (d: DriverDraft) => void }) {
  const [filter, setFilter] = useState('');
  const groups = new Map<string, { name: string; id: string; choices: Map<number, DriverDraft> }>();
  for (const { driver, name } of matches) {
    if (driver.via !== 'ascom') continue;
    const id = driver.device.prog_id;
    const key = id.toLowerCase();
    const row = groups.get(key) ?? { id, name, choices: new Map<number, DriverDraft>() };
    row.choices.set(driver.device.bits, driverDraft(driver, name));
    groups.set(key, row);
  }
  const rows = [...groups.values()].filter(({ name, id }) =>
    (name + ' ' + id).toLowerCase().includes(filter.trim().toLowerCase()));
  return (
    <>
      {groups.size > 4 && (
        <input type="search" aria-label="Filter drivers" placeholder="Filter drivers" autoComplete="off" spellCheck={false}
          value={filter} onKeyDown={(e) => { if (e.key === 'Enter') e.preventDefault(); }}
          onChange={(e) => setFilter(e.target.value)} />
      )}
      <div className="driver-list">
        {rows.length === 0 && <span role="status">No matches</span>}
        {rows.map(({ name, id, choices }) => (
          <div key={id} className="installed-driver">
            <div><strong>{name}</strong>{id !== name && <span className="muted">{id}</span>}</div>
            <div className="driver-bits">
              {[...choices].map(([bits, d]) => (
                <button key={bits} type="button" aria-label={`${name} · ${id} · ${bits}-bit`} onClick={() => onSelect(d)}>
                  {bits}-bit
                </button>
              ))}
            </div>
          </div>
        ))}
      </div>
    </>
  );
}

function assigned({ setup }: SetupState, id: string) {
  const mount = setup.mount?.connection;
  return [
    setup.main_camera?.driver, setup.guide_camera?.driver, setup.focuser?.driver,
    setup.filter_wheel?.driver, mount?.by === 'driver' ? mount.driver : undefined,
  ].some((d) => d?.via === 'ascom' && d.device.prog_id.toLowerCase() === id.toLowerCase())
    || (setup.power?.driver.via === 'ascom' && setup.power.driver.device.prog_id.toLowerCase() === id.toLowerCase())
    || (setup.panel?.driver === 'ascom' && setup.panel.device.prog_id.toLowerCase() === id.toLowerCase())
    || setup.rotator?.ascom?.prog_id.toLowerCase() === id.toLowerCase();
}

export default function DriverFields({ name, kind, driver, onChange, native, state }: Props) {
  const { send, error, sending } = useSend();
  const [matches, setMatches] = useState<FoundDriver[] | null>(null);
  const indi = driver.via === 'indi';
  const com = driver.via === 'ascom';
  const device = com ? driver.ascom : undefined;
  const dialog = useSend();
  const address = driver.address.trim();
  const change = (patch: Partial<DriverDraft>) => {
    setMatches(null);
    onChange({ ...driver, name: '', ...patch });
  };
  const find = () => void send(async () => {
    setMatches(null);
    const found = await discoverDrivers(com ? { via: 'ascom' } : indi ? { via: 'indi', address } : { via: 'alpaca', address: address || null });
    setMatches(found.filter((d) => d.class === kind));
  });
  return (
    <fieldset className="driver-fields" aria-label={`${name} connection`} disabled={sending || dialog.sending}>
      <div className="driver-row">
        {(native || state.ascom || com) && <label>Driver
          <select aria-label={`${name} driver`} value={driver.via} onChange={(e) => change({ via: e.target.value as DriverDraft['via'], address: '', number: '0', ascom: undefined })}>
            {native && <option value="native">{native}</option>}
            {(state.ascom || com) && <option value="ascom">ASCOM</option>}
            <option value="alpaca">Alpaca</option>
            {native && kind !== 'cover_calibrator' && <option value="indi">INDI</option>}
          </select>
        </label>}
        {com && <>
          <button type="button" onClick={find} disabled={!state.ascom}>{sending ? 'Scanning…' : 'Find'}</button>
          {device && state.ascom && !assigned(state, device.prog_id) && (
            <button type="button" onClick={() => void dialog.send(() => driverDialog({ class: kind, device }))}>
              Driver setup
            </button>
          )}
        </>}
        {(indi || driver.via === 'alpaca') && <>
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
        {device && <span className="driver-selection">{driver.name || device.prog_id} · {device.bits}-bit</span>}
        {com && !state.ascom && <span role="alert">ASCOM needs Windows</span>}
        {com && dialog.sending && <span role="status">Finish setup on the rig</span>}
        {com && dialog.error && <p className="command-error" role="alert">{dialog.error}</p>}
        {driver.via === 'alpaca' && driver.name && <span className="muted">{driver.name}</span>}
        {error && <p className="command-error" role="alert">{error}</p>}
        {matches && !matches.length && <span role="status">None found</span>}
        {com && !!matches?.length && (
          <Installed matches={matches} onSelect={(choice) => { onChange(choice); setMatches(null); }} />
        )}
        {!com && matches?.map((m, i) => (
          <button className="driver-result" key={i} type="button"
            onClick={() => { onChange(driverDraft(m.driver, m.name)); setMatches(null); }}>
            <strong>{m.name}</strong>
            <span>{description(m.driver)}</span>
          </button>
        ))}
      </>}
    </fieldset>
  );
}
