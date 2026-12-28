import { useEffect, useState, type ReactNode } from 'react';
import { Link, useNavigate } from 'react-router-dom';
import { changeSetup, findEquipment, getSetup } from '../api/client';
import type { FoundEquipment, MountConnection, MountMake, SetupState } from '../api/types';
import { useMayConfigure } from '../hooks/useRig';
import { useSend } from '../hooks/useSend';
import { draftOf, foundLines, setupOf, withModel, type CameraDraft, type SetupDraft } from '../setup';

const MAKES: [MountMake, string][] = [
  ['zwo', 'ZWO AM'],
  ['ioptron', 'iOptron CEM, GEM, HEM'],
  ['skywatcher', 'Sky-Watcher'],
  ['ten_micron', '10Micron'],
];
const WAYS: [MountConnection['by'], string][] = [
  ['serial', 'USB or serial'],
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

function CameraPart(props: {
  name: string;
  camera: CameraDraft;
  found: FoundEquipment;
  onChange: (camera: CameraDraft) => void;
}) {
  const { name, camera, found, onChange } = props;
  return (
    <Part name={name} on={camera.on} onSwitch={(on) => onChange({ ...camera, on })}>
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
          placeholder="If you have two alike"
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
        Speak to it over USB, without the maker’s library
      </label>
    </Part>
  );
}

function Form({ state }: { state: SetupState }) {
  const [draft, setDraft] = useState(() => draftOf(state.setup));
  const [found, setFound] = useState<FoundEquipment | null>(null);
  const search = useSend();
  const save = useSend();
  const navigate = useNavigate();
  const busy = search.sending || save.sending;
  const known = found ?? NOTHING_FOUND;
  const { mount, main, guide, focuser, wheel } = draft;
  const change = (to: Partial<SetupDraft>) => setDraft({ ...draft, ...to });
  const setMount = (to: Partial<typeof mount>) => change({ mount: { ...mount, ...to } });
  const setFocuser = (to: Partial<typeof focuser>) => change({ focuser: { ...focuser, ...to } });
  const setWheel = (to: Partial<typeof wheel>) => change({ wheel: { ...wheel, ...to } });
  return (
    <form
      className="controls setup-form"
      aria-label="Equipment"
      onSubmit={(event) => {
        event.preventDefault();
        void save.send(async () => {
          await changeSetup(setupOf(draft));
          void navigate('/devices');
        });
      }}
    >
      <fieldset className="setup-fields" disabled={state.fixed !== null || busy}>
        <div className="row">
          <Select
            label="This rig is"
            value={draft.simulate ? 'simulated' : 'real'}
            options={[
              ['real', 'Your own equipment'],
              ['simulated', 'Simulated, to try things out'],
            ]}
            onChange={(which) => change({ simulate: which === 'simulated' })}
          />
          {!draft.simulate && (
            <button type="button" onClick={() => void search.send(async () => setFound(await findEquipment()))}>
              {search.sending ? 'Looking…' : 'Look for equipment'}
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
            {found ? (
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
            ) : (
              <p className="muted">
                Looking lists what is connected to the daemon’s computer, to choose from below. What is in the rig now
                lets go for some seconds, and its coolers go off meanwhile.
              </p>
            )}
            <Part name="Mount" on={mount.on} onSwitch={(on) => setMount({ on })}>
              <div className="row">
                <Select label="Make" value={mount.make} options={MAKES} onChange={(make) => setMount({ make })} />
                <Select label="Connected by" value={mount.by} options={WAYS} onChange={(by) => setMount({ by })} />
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
                      label="Rate"
                      placeholder="The usual one"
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
              </div>
              <div className="row">
                <Text
                  label="Latitude, °"
                  placeholder="40.1"
                  value={mount.latitude}
                  onChange={(latitude) => setMount({ latitude })}
                />
                <Text
                  label="Longitude, °"
                  placeholder="-75.2"
                  value={mount.longitude}
                  onChange={(longitude) => setMount({ longitude })}
                />
                <Text
                  label="Tracks on without the daemon, minutes"
                  value={mount.stopAfter}
                  onChange={(stopAfter) => setMount({ stopAfter })}
                />
              </div>
              <p className="muted">
                Where the mount stands. South and west are negative. A wrong sign points the telescope at the wrong part
                of the sky. If the daemon dies, a slew is stopped at once, and the tracking once these minutes have
                passed without it. If the roof may be closed, the mount parks then, and the roof closes.
              </p>
            </Part>
            <CameraPart name="Main camera" camera={main} found={known} onChange={(to) => change({ main: to })} />
            <CameraPart name="Guide camera" camera={guide} found={known} onChange={(to) => change({ guide: to })} />
            <Part name="ZWO focuser (EAF)" on={focuser.on} onSwitch={(on) => setFocuser({ on })}>
              <div className="row">
                <Text
                  label="Focuser serial"
                  placeholder="If you have two"
                  value={focuser.serial}
                  choices={known.focusers}
                  onChange={(serial) => setFocuser({ serial })}
                />
                <Select
                  label="Moves end"
                  value={focuser.approach}
                  options={[
                    ['outward', 'Outward'],
                    ['inward', 'Inward'],
                  ]}
                  onChange={(approach) => setFocuser({ approach })}
                />
                <Text
                  label="Overshoot, steps"
                  value={focuser.overshoot}
                  onChange={(overshoot) => setFocuser({ overshoot })}
                />
              </div>
              <p className="muted">
                A move the other way goes past its target by the overshoot and comes back, to take up backlash. Use more
                than the focuser has.
              </p>
            </Part>
            <Part name="ZWO filter wheel (EFW)" on={wheel.on} onSwitch={(on) => setWheel({ on })}>
              <div className="row">
                <Text
                  label="Wheel serial"
                  placeholder="If you have two"
                  value={wheel.serial}
                  choices={known.filter_wheels}
                  onChange={(serial) => setWheel({ serial })}
                />
                <Text
                  label="Filters, by slot"
                  placeholder="L, R, G, B"
                  value={wheel.filters}
                  onChange={(filters) => setWheel({ filters })}
                />
              </div>
            </Part>
          </>
        )}
        <div className="row">
          <button type="submit">Save and connect</button>
        </div>
      </fieldset>
      {save.error && (
        <p className="command-error" role="alert">
          {save.error}
        </p>
      )}
    </form>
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
      <h2>Equipment</h2>
      {state?.fixed && <p className="notice">{state.fixed}.</p>}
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
      {!may && <p className="empty">Your account may not change the equipment.</p>}
      {may && state && <Form state={state} />}
      <p>
        <Link to="/devices">Back to the devices</Link>
      </p>
    </div>
  );
}
