import { useState } from 'react';
import type { ReactNode } from 'react';
import { setTriggers } from '../api/client';
import type { AutofocusRequest, AutofocusTriggers } from '../api/types';
import { useRig } from '../hooks/useRig';
import { useSend } from '../hooks/useSend';

/** A trigger with its limit: off, or on at the number in the field. */
interface Limit {
  on: boolean;
  text: string;
}
const limit = (value: number | null | undefined, usual: number): Limit => ({
  on: value != null,
  text: String(value ?? usual),
});
const valueOf = ({ on, text }: Limit) => (on ? Number(text) : null);

function LimitRow(props: {
  name: string;
  before: string;
  after: ReactNode;
  value: Limit;
  onChange: (value: Limit) => void;
}) {
  const { name, before, after, value, onChange } = props;
  return (
    <div className="trigger">
      <label className="check">
        <input type="checkbox" checked={value.on} onChange={(e) => onChange({ ...value, on: e.target.checked })} />
        {before}
      </label>
      <input
        type="number"
        inputMode="decimal"
        step="any"
        aria-label={name}
        disabled={!value.on}
        value={value.text}
        onChange={(e) => onChange({ ...value, text: e.target.value })}
      />
      <span>{after}</span>
    </div>
  );
}

function runText({ seconds, step, side, save }: AutofocusRequest) {
  return `${seconds} s, step ${step}, ${side} points each side${save ? '' : ', frames not saved'}`;
}

function same(a: AutofocusRequest, b: AutofocusRequest) {
  return a.seconds === b.seconds && a.step === b.step && a.side === b.side && a.save === b.save;
}

function Form({ request, complete, saved }: { request: AutofocusRequest; complete: boolean; saved?: AutofocusTriggers }) {
  const { devices } = useRig();
  const [filter, setFilter] = useState(saved?.filter ?? false);
  const [degrees, setDegrees] = useState(limit(saved?.degrees, 2));
  const [minutes, setMinutes] = useState(limit(saved?.minutes, 60));
  const [growth, setGrowth] = useState(limit(saved?.hfr_percent, 15));
  const { sending, error, send } = useSend();

  const path = devices.find((d) => d.id === request.camera)?.looks_through ?? [];
  const behind = devices.filter((d) => path.includes(d.id));
  const wheel = behind.some((d) => d.class === 'filter_wheel');
  const focuser = behind.find((d) => d.class === 'focuser')?.state;
  const unmeasured = focuser?.class === 'focuser' && focuser.temperature_c === null;

  const wanted: AutofocusTriggers = {
    request,
    filter,
    degrees: valueOf(degrees),
    minutes: valueOf(minutes),
    hfr_percent: valueOf(growth),
  };
  const limits = [wanted.degrees, wanted.minutes, wanted.hfr_percent];
  const whole = wanted.minutes === null || Number.isInteger(wanted.minutes);
  const valid = complete && whole && limits.every((value) => value === null || value > 0);
  const any = filter || limits.some((value) => value !== null);
  const wasOn =
    !!saved && (saved.filter || saved.degrees !== null || saved.minutes !== null || saved.hfr_percent !== null);
  const moved =
    filter !== (saved?.filter ?? false) ||
    wanted.degrees !== (saved?.degrees ?? null) ||
    wanted.minutes !== (saved?.minutes ?? null) ||
    wanted.hfr_percent !== (saved?.hfr_percent ?? null);
  const changed = moved || (any && !!saved && !same(request, saved.request));
  return (
    <form
      className="controls triggers"
      aria-label="Start by itself"
      onSubmit={(event) => {
        event.preventDefault();
        void send(() => setTriggers(wanted));
      }}
    >
      <h2>Start by itself</h2>
      <p className="muted">Before a light that is saved, when any of these has happened since the last run:</p>
      {wheel && (
        <div className="trigger">
          <label className="check">
            <input type="checkbox" checked={filter} onChange={(e) => setFilter(e.target.checked)} />
            The filter changed
          </label>
        </div>
      )}
      <LimitRow name="Degrees" before="Temperature changed" after="°C" value={degrees} onChange={setDegrees} />
      {degrees.on && unmeasured && (
        <p className="command-error">The focuser reports no temperature, so this starts nothing.</p>
      )}
      <LimitRow name="Percent" before="Stars grew" after="%" value={growth} onChange={setGrowth} />
      <LimitRow name="Minutes" before="Time passed" after="minutes" value={minutes} onChange={setMinutes} />
      <div className="row">
        <button type="submit" disabled={sending || !valid || !changed}>
          Save
        </button>
      </div>
      {wasOn && !same(request, saved.request) ? (
        <p className="muted">
          These runs use {runText(saved.request)}. Save again to have them use the settings above.
        </p>
      ) : (
        <p className="muted">These runs use the settings above: {runText(request)}.</p>
      )}
      {error && (
        <p className="command-error" role="alert">
          {error}
        </p>
      )}
    </form>
  );
}

/** When one camera's runs start by themselves, and with which settings. */
export default function FocusTriggers({ request, complete }: { request: AutofocusRequest; complete: boolean }) {
  const saved = useRig().triggers.find((t) => t.request.camera === request.camera);
  // starts again from what is saved, whoever saved it
  return <Form key={JSON.stringify(saved)} request={request} complete={complete} saved={saved} />;
}
