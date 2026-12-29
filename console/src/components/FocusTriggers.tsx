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
  return `${seconds} s, step ${step}, ${side} points/side${save ? '' : ', frames not saved'}`;
}

function same(a: AutofocusRequest, b: AutofocusRequest) {
  return a.seconds === b.seconds && a.step === b.step && a.side === b.side && a.save === b.save;
}

function Form({ request, complete, saved }: { request: AutofocusRequest; complete: boolean; saved?: AutofocusTriggers }) {
  const { devices } = useRig();
  const [filter, setFilter] = useState(saved?.filter ?? false);
  const [degrees, setDegrees] = useState(limit(saved?.degrees, 2));
  const [minutes, setMinutes] = useState(limit(saved?.minutes, 60));
  const [ceiling, setCeiling] = useState(limit(saved?.hfr_limit_px, 4));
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
    hfr_limit_px: valueOf(ceiling) ?? undefined,
  };
  const limits = [wanted.degrees, wanted.minutes, wanted.hfr_percent, wanted.hfr_limit_px ?? null];
  const whole = wanted.minutes === null || Number.isInteger(wanted.minutes);
  const valid = complete && whole && (wanted.hfr_limit_px ?? 0) <= 1000 && limits.every((value) => value === null || value > 0);
  const any = filter || limits.some((value) => value !== null);
  const wasOn =
    !!saved && (saved.filter || saved.degrees !== null || saved.minutes !== null || saved.hfr_percent !== null || saved.hfr_limit_px != null);
  const moved =
    filter !== (saved?.filter ?? false) ||
    wanted.degrees !== (saved?.degrees ?? null) ||
    wanted.minutes !== (saved?.minutes ?? null) ||
    wanted.hfr_percent !== (saved?.hfr_percent ?? null) ||
    wanted.hfr_limit_px !== saved?.hfr_limit_px;
  const changed = moved || (any && !!saved && !same(request, saved.request));
  return (
    <form
      className="panel controls triggers"
      aria-label="Refocus triggers"
      onSubmit={(event) => {
        event.preventDefault();
        void send(() => setTriggers(wanted));
      }}
    >
      <h3>Refocus triggers</h3>
      <p className="muted">Check before each saved light.</p>
      {wheel && (
        <div className="trigger">
          <label className="check">
            <input type="checkbox" checked={filter} onChange={(e) => setFilter(e.target.checked)} />
            Filter change
          </label>
        </div>
      )}
      <LimitRow name="Degrees" before="Temperature change" after="°C" value={degrees} onChange={setDegrees} />
      {degrees.on && unmeasured && (
        <p className="command-error">No temperature data. Trigger inactive.</p>
      )}
      <LimitRow name="Percent" before="HFR increase" after="%" value={growth} onChange={setGrowth} />
      <LimitRow name="Max HFR" before="HFR limit" after="px" value={ceiling} onChange={setCeiling} />
      {ceiling.on && <p className="muted">Native pixels. AF once, then pause if over.</p>}
      <LimitRow name="Minutes" before="Interval" after="min" value={minutes} onChange={setMinutes} />
      <div className="row">
        <button type="submit" className="primary" disabled={sending || !valid || !changed}>
          Save
        </button>
      </div>
      {wasOn && !same(request, saved.request) && (
        <p className="muted">
          Saved · {runText(saved.request)}. Save to update.
        </p>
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
