import NamedSetups from '../components/NamedSetups';
import { useNamedSetups } from '../hooks/useNamedSetups';
import PowerOutputs from '../components/PowerOutputs';
import DriverFields from '../components/DriverFields';
import { Trash2 } from 'lucide-react';
import { useEffect, useState, type ReactNode } from 'react';
import { Link, useNavigate } from 'react-router-dom';
import { changeSetup, findEquipment, getSetup } from '../api/client';
import type { FoundEquipment, MountConnection, MountMake, SetupState, StarProfile } from '../api/types';
import { starProfiles } from '../format';
import { useMayConfigure } from '../hooks/useRig';
import { useSend } from '../hooks/useSend';
import { draftOf, foundLines, limitsOf, setupOf, withModel, type CameraDraft, type SetupDraft } from '../setup';

const MAKES: [MountMake, string][] = [
  ['zwo', 'ZWO AM'],
  ['ioptron', 'iOptron CEM, GEM, HEM'],
  ['skywatcher', 'Sky-Watcher'],
  ['ten_micron', '10Micron'],
];
const WAYS: [MountConnection['by'], string][] = [
  ['serial', 'USB / serial'],
  ['network', 'Network'],
  ['simulated', 'Simulated'],
];
const NOTHING_FOUND: FoundEquipment = {
  cameras: [],
  focusers: [],
  filter_wheels: [],
  serial_ports: [],
  problems: [],
};

function Text(props: {
  label: string;
  value: string;
  onChange: (value: string) => void;
  placeholder?: string;
  choices?: string[];
}) {
  const { label, value, onChange, placeholder, choices } = props;
  const list = `choices-${label.toLowerCase().replaceAll(/\W+/g, '-')}`;
  return (
    <label>
      {label}
      <input
        type="text"
        autoComplete="off"
        spellCheck={false}
        placeholder={placeholder}
        value={value}
        list={choices?.length ? list : undefined}
        onChange={(e) => onChange(e.target.value)}
      />
      {!!choices?.length && (
        <datalist id={list}>
          {choices.map((choice) => (
            <option key={choice} value={choice} />
          ))}
        </datalist>
      )}
    </label>
  );
}

function Select<T extends string>(props: {
  label: string;
  value: T;
  options: readonly (readonly [T, string])[];
  onChange: (value: T) => void;
}) {
  return (
    <label>
      {props.label}
      <select value={props.value} onChange={(e) => props.onChange(e.target.value as T)}>
        {props.options.map(([value, name]) => (
          <option key={value} value={value}>
            {name}
          </option>
        ))}
      </select>
    </label>
  );
}

/** One kind of equipment, whose fields show once the rig has it. */
function Part(props: { name: string; on: boolean; onSwitch: (on: boolean) => void; children: ReactNode }) {
  return (
    <div className="setup-part">
      <label className="check">
        <input type="checkbox" checked={props.on} onChange={(e) => props.onSwitch(e.target.checked)} />
        {props.name}
      </label>
      {props.on && props.children}
    </div>
  );
}

type Clearance = SetupDraft['clearance'];

function Horizon({ draft }: { draft: Clearance }) {
  let limits;
  try {
    limits = limitsOf(draft);
  } catch {
    return null;
  }
  const { horizon, min_altitude: floor, max_altitude: top } = limits;
  if (!horizon.length) return null;
  const first = horizon[0]!;
  const last = horizon[horizon.length - 1]!;
  const north = last.altitude + (first.altitude - last.altitude) * (360 - last.azimuth) /
    (360 - last.azimuth + first.azimuth);
  const points = horizon.map(({ azimuth, altitude }) => `${azimuth},${90 - altitude}`).join(' ');
  return (
    <div className="setup-horizon">
      <svg role="img" aria-label="Horizon and altitude limits" viewBox="0 0 360 180" preserveAspectRatio="none">
        <path d="M90 0V180 M180 0V180 M270 0V180 M0 90H360" stroke="currentColor" opacity=".25" />
        <path d={`M0 0H360V${90 - top}H0Z M0 180H360V${90 - floor}H0Z`} fill="currentColor" opacity=".16" />
        <polygon points={`0,180 0,${90 - north} ${points} 360,${90 - north} 360,180`} fill="var(--color-primary-alpha-20)" />
        <polyline points={`0,${90 - north} ${points} 360,${90 - north}`} fill="none" stroke="var(--color-primary)"
          vectorEffect="non-scaling-stroke" strokeWidth="2" />
      </svg>
      <div aria-hidden="true">{[...'NESWN'].map((dir, i) => <span key={i}>{dir}</span>)}</div>
    </div>
  );
}

function MountLimitsPart({ draft: c, change }: { draft: Clearance; change: (to: Partial<Clearance>) => void }) {
  const point = (i: number, edit: Partial<Clearance['horizon'][number]>) =>
    change({ horizon: c.horizon.map((p, j) => i === j ? { ...p, ...edit } : p) });
  return (
    <Part name="Mount limits" on={c.on} onSwitch={(on) => change({ on })}>
      <div className="row">
        <Text label="Min alt (°)" value={c.minAlt} onChange={(minAlt) => change({ minAlt })} />
        <Text label="Max alt (°)" value={c.maxAlt} onChange={(maxAlt) => change({ maxAlt })} />
        <Text label="Min Dec (°)" value={c.minDec} onChange={(minDec) => change({ minDec })} />
        <Text label="Max Dec (°)" value={c.maxDec} onChange={(maxDec) => change({ maxDec })} />
      </div>
      <Horizon draft={c} />
      {c.horizon.map((p, i) => (
        <div className="row horizon-point" key={i}>
          <Text label="Azimuth (°)" value={p.azimuth} onChange={(azimuth) => point(i, { azimuth })} />
          <Text label="Horizon (°)" value={p.altitude} onChange={(altitude) => point(i, { altitude })} />
          <button type="button" aria-label={`Remove point ${i + 1}`}
            onClick={() => change({ horizon: c.horizon.filter((_, j) => i !== j) })}><Trash2 size={17} aria-hidden="true" /></button>
        </div>
      ))}
      <div className="row">
        <button type="button" disabled={c.horizon.length >= 720}
          onClick={() => change({ horizon: [...c.horizon, { azimuth: '', altitude: '' }] })}>Add horizon</button>
        <span>North 0° · East 90°</span>
      </div>
      <label className="check">
        <input type="checkbox" checked={c.pier} onChange={(e) => change({ pier: e.target.checked })} />
        Pier limits · Hour angle
      </label>
      {c.pier && (
        <div className="row">
          <Text label="East min (h)" value={c.eastMin} onChange={(eastMin) => change({ eastMin })} />
          <Text label="East max (h)" value={c.eastMax} onChange={(eastMax) => change({ eastMax })} />
          <Text label="West min (h)" value={c.westMin} onChange={(westMin) => change({ westMin })} />
          <Text label="West max (h)" value={c.westMax} onChange={(westMax) => change({ westMax })} />
        </div>
      )}
      <label className="check">
        <input type="checkbox" checked={c.home} onChange={(e) => change({ home: e.target.checked })} />
        Home path clear
      </label>
      <label className="check">
        <input type="checkbox" checked={c.assumed} onChange={(e) => change({ assumed: e.target.checked })} />
        Allow assumed position
      </label>
    </Part>
  );
}

function CameraPart(props: {
  name: string;
  camera: CameraDraft;
  state: SetupState;
  found: FoundEquipment;
  onChange: (camera: CameraDraft) => void;
}) {
  const { name, camera, found, onChange } = props;
  return (
    <Part name={name} on={camera.on} onSwitch={(on) => onChange({ ...camera, on })}>
      <DriverFields state={props.state} kind="camera" name={name} native="regain" driver={camera.driver}
        onChange={(driver) => onChange({ ...camera, driver })} />
      {camera.driver.via === 'native' && <>
        <div className="row">
          <Text
            label={`${name} model`}
            placeholder="ZWO ASI2600MM Pro"
            value={camera.model}
            choices={[...new Set(found.cameras.map((c) => c.model))]}
            onChange={(model) => onChange(withModel(camera, model, found.cameras))}
          />
          <Text
            label={`${name} serial`}
            placeholder="For identical models"
            value={camera.serial}
            onChange={(serial) => onChange({ ...camera, serial })}
          />
        </div>
        <label className="check">
          <input
            type="checkbox"
            checked={camera.direct}
            onChange={(e) => onChange({ ...camera, direct: e.target.checked })}
          />
          Direct USB
        </label>
      </>}
    </Part>
  );
}

function Form({ state }: { state: SetupState }) {
  const [draft, setDraft] = useState(() => draftOf(state.setup));
  const [found, setFound] = useState<FoundEquipment | null>(null);
  const search = useSend();
  const save = useSend();
  const navigate = useNavigate();
  const catalog = useNamedSetups(state, draft, setDraft, save.clear);
  useEffect(() => {
    if (save.error) document.querySelector('.setup-form > .command-error')?.scrollIntoView?.({ block: 'center' });
  }, [save.error]);
  const [switching, lock] = useState(false);
  const busy = switching || search.sending || save.sending;
  const known = found ?? NOTHING_FOUND;
  const { mount, main, guide, focuser, wheel, optics, power, panel, rotator } = draft;
  const change = (to: Partial<SetupDraft>) => setDraft({ ...draft, ...to });
  const setPower = (to: Partial<typeof power>) => change({ power: { ...power, ...to } });
  const setPanel = (to: Partial<typeof panel>) => change({ panel: { ...panel, ...to } });
  const setRotator = (to: Partial<typeof rotator>) => change({ rotator: { ...rotator, ...to } });
  const setOptics = (to: Partial<typeof optics>) => change({ optics: { ...optics, ...to } });
  const setBand = (index: number, to: Partial<(typeof optics.filters)[number]>) =>
    setOptics({ filters: optics.filters.map((f, i) => i === index ? { ...f, ...to } : f) });
  const setMount = (to: Partial<typeof mount>) => change({ mount: { ...mount, ...to } });
  const setFocuser = (to: Partial<typeof focuser>) => change({ focuser: { ...focuser, ...to } });
  const setWheel = (to: Partial<typeof wheel>) => change({ wheel: { ...wheel, ...to } });
  return (
    <>
    {!state.fixed && <NamedSetups catalog={catalog} busy={busy} lock={lock} />}
    <form id="equipment-form"
      className="panel controls setup-form"
      aria-label="Equipment"
      onSubmit={(event) => {
        event.preventDefault();
        void save.send(async () => {
          if (catalog.editing) {
            await catalog.save(setupOf(draft));
            document.querySelector('.saved-setups')?.scrollIntoView?.({ block: 'nearest' });
            return;
          }
          await changeSetup(setupOf(draft));
          void navigate('/devices');
        });
      }}
    >
      <fieldset className="setup-fields" disabled={state.fixed !== null || busy}>
        <div className="row">
          <Select
            label="Rig"
            value={draft.simulate ? 'simulated' : 'real'}
            options={[
              ['real', 'Hardware'],
              ['simulated', 'Simulated'],
            ]}
            onChange={(which) => change({ simulate: which === 'simulated', power: { ...power, outputs: [] } })}
          />
          <Select
            label="Local files"
            value={draft.imageFormat}
            options={[['fits', 'FITS'], ['xisf', 'XISF']]}
            onChange={(imageFormat) => change({ imageFormat })}
          />
          {!draft.simulate && (
            <button type="button" onClick={() => void search.send(async () => setFound(await findEquipment()))}>
              {search.sending ? 'Scanning…' : 'Scan USB'}
            </button>
          )}
        </div>
        {search.error && (
          <p className="command-error" role="alert">
            {search.error}
          </p>
        )}
        {!draft.simulate && (
          <>
            <p className="muted">USB scan disconnects devices and stops cooling.</p>
            {found && (
              <div role="status" className="setup-found">
                {foundLines(found).map((line) => (
                  <p key={line}>{line}</p>
                ))}
                {found.problems.map((problem) => (
                  <p key={problem} className="attention">
                    {problem}
                  </p>
                ))}
              </div>
            )}
            <Part name="Mount" on={mount.on} onSwitch={(on) => setMount({ on })}>
              <DriverFields state={state} name="Mount" kind="mount" native="regain" driver={mount.driver}
                onChange={(driver) => setMount({ driver })} />
              {mount.driver.via === 'native' && <div className="row">
                <Select label="Make" value={mount.make} options={MAKES} onChange={(make) => setMount({ make })} />
                <Select label="Connection" value={mount.by} options={WAYS} onChange={(by) => setMount({ by })} />
                {mount.by === 'serial' && (
                  <>
                    <Text
                      label="Port"
                      placeholder="COM4"
                      value={mount.port}
                      choices={known.serial_ports.map((p) => p.port)}
                      onChange={(port) => setMount({ port })}
                    />
                    <Text
                      label="Baud rate"
                      placeholder="Default"
                      value={mount.baud}
                      onChange={(baud) => setMount({ baud })}
                    />
                  </>
                )}
                {mount.by === 'network' && (
                  <Text
                    label="Address"
                    placeholder="192.168.1.40:8899"
                    value={mount.address}
                    onChange={(address) => setMount({ address })}
                  />
                )}
              </div>}
              <div className="row">
                <Text
                  label="Latitude (°)"
                  placeholder="40.1"
                  value={mount.latitude}
                  onChange={(latitude) => setMount({ latitude })}
                />
                <Text
                  label="Longitude (°)"
                  placeholder="-75.2"
                  value={mount.longitude}
                  onChange={(longitude) => setMount({ longitude })}
                />
                <Text
                  label="Tracking timeout (min)"
                  value={mount.stopAfter}
                  onChange={(stopAfter) => setMount({ stopAfter })}
                />
              </div>
              <p className="muted">
                South and west use negative values. The watchdog stops slews on disconnect and tracking after timeout.
              </p>
            </Part>
            <CameraPart state={state} name="Main camera" camera={main} found={known} onChange={(to) => change({ main: to })} />
            <CameraPart state={state} name="Guide camera" camera={guide} found={known} onChange={(to) => change({ guide: to })} />
            <Part name="Focuser" on={focuser.on} onSwitch={(on) => setFocuser({ on })}>
              <DriverFields state={state} kind="focuser" name="Focuser" native="ZWO EAF" driver={focuser.driver}
                onChange={(driver) => setFocuser({ driver })} />
              <div className="row">
                {focuser.driver.via === 'native' && <Text
                  label="Focuser serial"
                  placeholder="Optional"
                  value={focuser.serial}
                  choices={known.focusers}
                  onChange={(serial) => setFocuser({ serial })}
                />}
                <Select
                  label="Final approach"
                  value={focuser.approach}
                  options={[
                    ['outward', 'Outward'],
                    ['inward', 'Inward'],
                  ]}
                  onChange={(approach) => setFocuser({ approach })}
                />
                <Text
                  label="Overshoot (steps)"
                  value={focuser.overshoot}
                  onChange={(overshoot) => setFocuser({ overshoot })}
                />
              </div>
              <p className="muted">
                Set overshoot above measured backlash.
              </p>
            </Part>
            <Part name="Filter wheel" on={wheel.on} onSwitch={(on) => setWheel({ on })}>
              <DriverFields state={state} kind="filter_wheel" name="Wheel" native="ZWO EFW" driver={wheel.driver}
                onChange={(driver) => setWheel({ driver })} />
              <div className="row">
                {wheel.driver.via === 'native' && <Text
                  label="Wheel serial"
                  placeholder="Optional"
                  value={wheel.serial}
                  choices={known.filter_wheels}
                  onChange={(serial) => setWheel({ serial })}
                />}
                <Text
                  label="Filter order"
                  placeholder="L, R, G, B"
                  value={wheel.filters}
                  onChange={(filters) => setWheel({ filters })}
                />
              </div>
            </Part>
          </>
        )}
        {(draft.simulate || mount.on) && (
          <MountLimitsPart draft={draft.clearance} change={(to) => change({ clearance: { ...draft.clearance, ...to } })} />
        )}
        {(draft.simulate || main.on) && (
          <Part name="Rotator" on={rotator.on} onSwitch={(on) => setRotator({ on })}>
            {!draft.simulate && <DriverFields state={state} name="Rotator" kind="rotator" driver={rotator.driver}
              onChange={(driver) => setRotator({ driver })} />}
            <div className="row">
              <Text label="Min angle (°)" value={rotator.min} onChange={(min) => setRotator({ min })} />
              <Text label="Max angle (°)" value={rotator.max} onChange={(max) => setRotator({ max })} />
              <label className="check">
                <input type="checkbox" checked={rotator.reversed} onChange={(e) => setRotator({ reversed: e.target.checked })} />
                Reverse direction
              </label>
            </div>
          </Part>
        )}
        {(draft.simulate || main.on) && (
          <Part name="Flat panel" on={panel.on} onSwitch={(on) => setPanel({ on })}>
            {!draft.simulate && (
              <>
                <DriverFields state={state} name="Panel" kind="cover_calibrator" native="Deep Sky Dad OFP2"
                  driver={panel.driver} onChange={(driver) => setPanel({ driver })} />
                {panel.driver.via === 'native' && <div className="row">
                  <Text label="OFP2 serial" value={panel.serial} onChange={(serial) => setPanel({ serial })} />
                </div>}
              </>
            )}
          </Part>
        )}
        <Part name="Power" on={power.on} onSwitch={(on) => setPower({ on, outputs: [] })}>
          {!draft.simulate && <DriverFields state={state} name="Power" kind="switch" driver={power.driver}
            onChange={(driver) => setPower({ driver, outputs: [] })} />}
          <PowerOutputs setup={state.setup} simulate={draft.simulate} power={power}
            change={(outputs) => setPower({ outputs })} />
        </Part>
        {(draft.simulate || main.on) && (
          <Part name="Optics" on={optics.on} onSwitch={(on) => setOptics({ on })}>
            <div className="row">
              <Text label="Telescope" value={optics.name} onChange={(name) => setOptics({ name })} />
              <Text label="Focal length (mm)" value={optics.focal} onChange={(focal) => setOptics({ focal })} />
              <Text label="Aperture (mm)" value={optics.aperture} onChange={(aperture) => setOptics({ aperture })} />
            </div>
            <div className="row">
              <label>
                Star detection
                <select value={optics.stars} onChange={e => setOptics({ stars: e.target.value as StarProfile })}>
                  <option value="standard">{starProfiles.standard}</option>
                  <option value="widefield">{starProfiles.widefield} · ≥ 1.2″/px</option>
                  <option value="longfocal">{starProfiles.longfocal} · ≤ 0.6″/px</option>
                </select>
              </label>
            </div>
            {optics.filters.map(({ filter, width }, index) => (
              <div className="row" key={index}>
                <Text label="Filter" value={filter} placeholder="Ha" onChange={(filter) => setBand(index, { filter })} />
                <Text label="Bandwidth (nm)" value={width} placeholder="3" onChange={(width) => setBand(index, { width })} />
                <button type="button" aria-label={`Remove ${filter || 'filter'}`}
                  onClick={() => setOptics({ filters: optics.filters.filter((_, i) => i !== index) })}>Remove</button>
              </div>
            ))}
            <div className="row">
              <button type="button" onClick={() => setOptics({ filters: [...optics.filters, { filter: '', width: '' }] })}>
                Add bandwidth
              </button>
            </div>
          </Part>
        )}
        <div className="row">
          {catalog.editing ? <>
            <button type="submit" className="primary">{catalog.submit}</button>
            <button type="button" onClick={catalog.cancel}>Cancel</button>
          </> : <>
            <button type="submit" className="primary">Save & connect</button>
            {!busy && <Link to="/devices">{state.fixed ? 'Back' : 'Cancel'}</Link>}
          </>}
        </div>
      </fieldset>
      {save.error && (
        <p className="command-error" role="alert">
          {save.error}
        </p>
      )}
    </form>
    </>
  );
}

/** Which equipment the rig has. */
export default function SetupPage() {
  const [state, setState] = useState<SetupState | null>(null);
  const [error, setError] = useState<string | null>(null);
  const may = useMayConfigure();
  useEffect(() => {
    let current = true;
    getSetup().then(
      (state) => current && setState(state),
      (e: unknown) => current && setError(e instanceof Error ? e.message : String(e)),
    );
    return () => {
      current = false;
    };
  }, []);
  return (
    <div className="setup-page">
      <h2 className="page-title">Equipment</h2>
      {state?.fixed && <p className="notice notice-warning">{state.fixed}.</p>}
      {state?.problem && (
        <p className="notice notice-error" role="alert">
          {state.problem}
        </p>
      )}
      {error && may && (
        <p className="command-error" role="alert">
          {error}
        </p>
      )}
      {!may && <p className="empty">Configure access required</p>}
      {may && state && <Form state={state} />}
      {(!may || !state) && <Link to="/devices">Back to devices</Link>}
    </div>
  );
}
