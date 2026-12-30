import { useEffect, useState } from 'react';
import OpenRoof from '../components/OpenRoof';
import Dome from '../components/Dome';
import {
  closeRoof,
  drillSafety,
  getSafetySettings,
  liveRig,
  overrideSafety,
  setSafety,
  shutDown,
  testSafety,
} from '../api/client';
import type { SafetyKind, SafetySettings, SafetySourceState, SafetyState } from '../api/types';
import { useMayConfigure, useMayOperate, useRig } from '../hooks/useRig';
import { useSend } from '../hooks/useSend';
import {
  doingText,
  KINDS,
  METRICS,
  knownUnsafe,
  newSource,
  ownTiming,
  readingText,
  RESPONSES,
  responsesOf,
  settingsOf,
  sourceDraft,
  sourceOf,
  sourceText,
  TIMINGS,
  type SourceDraft,
} from '../safety';

function Trouble({ error }: { error: string | null }) {
  return error ? (
    <p className="command-error" role="alert">
      {error}
    </p>
  ) : null;
}

const VERDICTS: Record<SafetyState['verdict']['is'], string> = {
  unwatched: 'Weather and roof unmonitored. Stay with the rig during plans.',
  safe: 'Safe',
  settling: 'Safe again. Waiting to resume.',
  unsafe: 'Plans and light runs paused.',
};

/** Lets someone who can see the sky answer for a source. */
function Override({ source }: { source: SafetySourceState }) {
  const [minutes, setMinutes] = useState('');
  const { sending, error, send } = useSend();
  if (source.overridden_until_ms !== null) {
    return (
      <div className="row">
        <button
          type="button"
          disabled={sending}
          onClick={() => void send(() => overrideSafety({ source: source.name, minutes: 0 }))}
        >
          End override
        </button>
        <Trouble error={error} />
      </div>
    );
  }
  const duration = Number(minutes);
  const valid = Number.isInteger(duration) && duration >= 1 && duration <= 720;
  return (
    <details>
      <summary>Override</summary>
      <p className="attention">
        Verify safety in person. Readings ignored until timeout or daemon restart.
        {source.kind === 'roof' && ' The mount may move under a closed roof.'}
      </p>
      <form
        className="row"
        aria-label={`Override ${source.name}`}
        onSubmit={(event) => {
          event.preventDefault();
          if (valid && !sending) void send(() => overrideSafety({ source: source.name, minutes: duration }));
        }}
      >
        <label>
          Minutes
          <input
            type="number"
            inputMode="numeric"
            min="1"
            max="720"
            value={minutes}
            onChange={(e) => setMinutes(e.target.value)}
          />
        </label>
        <button type="submit" className="caution" disabled={!valid || sending}>
          Override source
        </button>
      </form>
      <Trouble error={error} />
    </details>
  );
}

/** Shows that the rig does what a source asks for, by doing it. */
function Drill({ source, wait }: { source: SafetySourceState; wait: boolean }) {
  const { sending, error, send } = useSend();
  const does = {
    hold: '',
    stop: ' and stops the mount',
    park: ' and parks the mount',
    close: ', parks the mount and closes the roof',
  }[source.response];
  return (
    <details>
      <summary>Drill</summary>
      <p className="attention">
        Live drill. Marks this source unsafe, aborts the frame{does}.
        {source.response === 'close' && ' Reopen manually.'}
      </p>
      <button
        type="button"
        className="caution"
        disabled={sending || wait}
        onClick={() => void send(() => drillSafety({ source: source.name }))}
      >
        Run drill
      </button>
      <Trouble error={error} />
    </details>
  );
}

/** Ends the night, or only shuts the roof. */
function Closing({ closes, wait }: { closes: boolean; wait: boolean }) {
  const { sending, error, send } = useSend();
  return (
    <section className="panel shutdown" aria-label="Shutdown controls">
      {closes && (
        <details>
          <summary>Close roof</summary>
          <p className="attention">
            Stops capture, parks the mount and closes the roof. Plans wait for reopening. Stop halts the roof.
          </p>
          <button type="button" className="caution" disabled={sending || wait} onClick={() => void send(closeRoof)}>
            Park & close
          </button>
        </details>
      )}
      <details>
        <summary>Shut down</summary>
        <p className="attention">
          Ends all plans and runs, parks the mount{closes && ', closes the roof'} and turns off cooling.
          The daemon stays online.
        </p>
        <button type="button" className="caution" disabled={sending || wait} onClick={() => void send(shutDown)}>
          End night
        </button>
      </details>
      <Trouble error={error} />
    </section>
  );
}

function SampleAge({ at, age }: { at: number; age: number }) {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    const tick = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(tick);
  }, []);
  return <>{Math.floor(Math.max(0, now - at) / 1000 + age)} s</>;
}

function Source({ source, wait }: { source: SafetySourceState; wait: boolean }) {
  const mayOperate = useMayOperate();
  const { session, safety } = useRig();
  const mayConfigure = useMayConfigure();
  const opening = safety?.step === 'opening';
  const { text, attention } = sourceText(source);
  const shutter = source.kind === 'roof' && !source.drill && !source.failed_checks
    && ['safe', 'unsafe'].includes(source.phase) ? source.reading?.roof : null;
  const metric = source.limit && METRICS[source.limit.metric];
  const sample = source.reading?.sample;
  const words = (list: [string, string][], key: string) => list.find(([k]) => k === key)![1];
  return (
    <article className="panel controls safety-source">
      <h3>{source.name}</h3>
      {source.network === 'bridge' && <span className="attention">Remote bridge</span>}
      <dl className="frame-facts">
        <div>
          <dt>{shutter ? 'Shutter' : words(KINDS, source.kind)}</dt>
          <dd className={attention ? 'attention' : undefined}>
            {shutter ? shutter[0].toUpperCase() + shutter.slice(1) : text}
          </dd>
        </div>
        {source.enabled && (
          <>
            {metric && source.limit && <>
              <div><dt>{metric.name}</dt>
                <dd>{sample ? `${+sample.value.toFixed(3)} ${metric.unit}` : 'No reading'}</dd></div>
              <div><dt>{metric.lower ? 'Minimum' : 'Maximum'}</dt>
                <dd>{source.limit.threshold} {metric.unit}</dd></div>
              {source.answered_at_ms != null && sample && (
                <div><dt>Age</dt><dd><SampleAge at={source.answered_at_ms} age={sample.age_seconds} /></dd></div>
              )}
            </>}
            {!shutter && source.phase !== 'safe' && (!metric || !sample || source.phase !== 'unsafe') && (
              <div><dt>Reason</dt><dd>{source.reason}</dd></div>
            )}
            <div>
              <dt>Updated</dt>
              <dd>
                {source.answered_at_ms === null ? 'Never' : new Date(source.answered_at_ms).toLocaleTimeString()}
              </dd>
            </div>
            <div>
              <dt>When unsafe</dt>
              <dd>{words(RESPONSES, source.response)}</dd>
            </div>
            {source.kind === 'roof' && (
              <div>
                <dt>Control</dt>
                <dd>{source.opens ? 'Open & close' : source.closes ? 'Close only' : 'Monitor only'}</dd>
              </div>
            )}
          </>
        )}
      </dl>
      {source.overridden_until_ms !== null && (
        <p className="attention">Ignored until {new Date(source.overridden_until_ms).toLocaleTimeString()}</p>
      )}
      {source.enabled && source.follows && source.dome && (
        <Dome source={source} status={source.dome} canManage={mayConfigure && !session?.live && !liveRig()} />
      )}
      {mayConfigure && !session?.live && !liveRig() && source.enabled && source.opens && source.kind === 'roof' &&
        <OpenRoof source={source} />}
      {mayOperate && !session?.live && !opening && source.enabled && <Override source={source} />}
      {mayOperate && !opening && source.enabled && source.response !== 'hold' && <Drill source={source} wait={wait} />}
    </article>
  );
}

function SourceFields(props: { draft: SourceDraft; onChange: (draft: SourceDraft) => void; onRemove: () => void }) {
  const { draft, onRemove } = props;
  const { sending, error, send } = useSend();
  const [said, setSaid] = useState<{ text: string; attention: boolean } | null>(null);
  const change = (to: Partial<SourceDraft>) => {
    setSaid(null);
    props.onChange({ ...draft, ...to });
  };
  const source = sourceOf(draft);
  const metric = METRICS[draft.metric];
  const local = draft.kind === 'limit' && metric.local;
  const test = async () => {
    setSaid(null);
    const { reading, problem, milliseconds } = await testSafety(source!);
    const text = reading ? `${readingText(reading)} · ${milliseconds} ms` : (problem ?? 'No response');
    setSaid({ text: `${text}.`, attention: !reading?.safe });
  };
  return (
    <fieldset className="setup-part" aria-label={draft.name || 'Source'}>
      <div className="row">
        <label>
          Name
          <input type="text" autoComplete="off" value={draft.name} onChange={(e) => change({ name: e.target.value })} />
        </label>
        <label>
          Type
          <select
            value={draft.kind}
            onChange={(e) => {
              const kind = e.target.value as SafetyKind;
              const can = responsesOf(kind).some(([response]) => response === draft.response);
              change({ kind, timing: null, response: can ? draft.response : 'park' });
            }}
          >
            {KINDS.map(([kind, name]) => (
              <option key={kind} value={kind}>
                {name}
              </option>
            ))}
          </select>
        </label>
      </div>
      {draft.kind === 'limit' && (
        <div className="row">
          <label>Reading
            <select value={draft.metric} onChange={e => {
              const next = e.target.value as SourceDraft['metric'];
              change({ metric: next, threshold: '',
                ...(draft.name === metric.name && { name: METRICS[next].name }) });
            }}>
              {Object.entries(METRICS).map(([key, m]) => <option key={key} value={key}>{m.name}</option>)}
            </select>
          </label>
          <label>{metric.lower ? 'Min' : 'Max'} ({metric.unit})
            <input type="number" step="any" min={metric.min} max={metric.max}
              value={draft.threshold} onChange={e => change({ threshold: e.target.value })} />
          </label>
        </div>
      )}
      <div className="row">
        {!local && <>
        <label>
          Alpaca URL
          <input
            type="text"
            inputMode="url"
            autoComplete="off"
            autoCapitalize="none"
            spellCheck={false}
            placeholder="http://192.168.1.30:11111"
            value={draft.address}
            onChange={(e) => change({ address: e.target.value })}
          />
        </label>
        <label>
          Device number
          <input
            type="number"
            inputMode="numeric"
            min="0"
            value={draft.device}
            onChange={(e) => change({ device: e.target.value })}
          />
        </label>
        </>}
        <label>
          When unsafe
          <select
            value={draft.response}
            onChange={(e) => change({ response: e.target.value as SourceDraft['response'] })}
          >
            {responsesOf(draft.kind).map(([response, name]) => (
              <option key={response} value={response}>
                {name}
              </option>
            ))}
          </select>
        </label>
      </div>
      <label className="check">
        <input type="checkbox" checked={draft.enabled} onChange={(e) => change({ enabled: e.target.checked })} />
        Monitor
      </label>
      {!local && <label className="check">
        <input type="checkbox" checked={draft.connect} onChange={(e) => change({ connect: e.target.checked })} />
        Auto-connect
      </label>}
      {draft.kind === 'roof' && (
        <>
          <label className="check">
            <input type="checkbox" checked={draft.clears} onChange={(e) => change({ clears: e.target.checked })} />
            Telescope clears roof in all positions
          </label>
          <label className="check">
            <input type="checkbox" checked={draft.closes}
              onChange={(e) => change({ closes: e.target.checked, opens: e.target.checked && draft.opens })} />
            Allow roof closure
          </label>
          {draft.closes && <>
            <p className="attention">
              Closes on request, safety triggers, plan parking or daemon failure.{' '}
              {draft.clears ? 'Closes without waiting for parking.' : 'Requires confirmed parking.'}
            </p>
            <label className="check">
              <input type="checkbox" checked={draft.opens} onChange={(e) => change({ opens: e.target.checked })} />
              Allow opening
            </label>
            {draft.opens && <p className="attention">Requires a safety monitor, parked mount and on-site confirmation.</p>}
          </>}
          <label className="check">
            <input type="checkbox" checked={draft.follows} onChange={e => change({ follows: e.target.checked })} />
            Allow dome following
          </label>
          {draft.follows && <p className="attention">Integrated domes only. Start from Safety.</p>}
          <label className="check">
            <input
              type="checkbox"
              checked={draft.simulated}
              onChange={(e) => change({ simulated: e.target.checked })}
            />
            Simulated roof only (accepts simulated park)
          </label>
        </>
      )}
      <label className="check">
        <input
          type="checkbox"
          checked={draft.timing === null}
          onChange={(e) => change({ timing: e.target.checked ? null : ownTiming(draft.kind) })}
        />
        Default timing
      </label>
      {draft.timing && (
        <div className="row">
          {TIMINGS.filter(([key]) => draft.kind !== 'limit' || key !== 'failed_checks').map(([key, name]) => (
            <label key={key}>
              {name}
              <input
                type="number"
                inputMode="decimal"
                step="any"
                value={draft.timing![key]}
                onChange={(e) => change({ timing: { ...draft.timing!, [key]: e.target.value } })}
              />
            </label>
          ))}
        </div>
      )}
      <div className="row">
        <button type="button" disabled={sending || !source} onClick={() => void send(test)}>
          {sending ? 'Testing…' : 'Test source'}
        </button>
        <button type="button" onClick={onRemove}>
          Remove
        </button>
      </div>
      {said && (
        <p role="status" className={said.attention ? 'attention' : undefined}>
          {said.text}
        </p>
      )}
      <Trouble error={error} />
    </fieldset>
  );
}

function SettingsForm({ settings, onSaved }: { settings: SafetySettings; onSaved: () => void }) {
  const [drafts, setDrafts] = useState(() => settings.sources.map(sourceDraft));
  const [minutes, setMinutes] = useState(String(settings.resume_minutes));
  const { sending, error, send } = useSend();
  const [warm, setWarm] = useState(!!settings.warm_up);
  const [to, setTo] = useState(String(settings.warm_up?.to_c ?? 5));
  const [duration, setDuration] = useState(String(settings.warm_up?.seconds ?? 600));
  const wanted = settingsOf(drafts, minutes);
  const validWarm = !warm || (to !== '' && Number.isInteger(+to) && +to >= -100 && +to <= 50 &&
    Number.isInteger(+duration) && +duration >= 1 && +duration <= 7200);
  if (wanted && warm) wanted.warm_up = { to_c: +to, seconds: +duration };
  const add = (kind: SafetyKind) =>
    setDrafts([...drafts, newSource(kind, 1 + Math.max(-1, ...drafts.map((d) => d.key)))]);
  return (
    <form
      className="controls"
      aria-label="Safety settings"
      onSubmit={(event) => {
        event.preventDefault();
        if (!wanted || !validWarm) return;
        void send(async () => {
          await setSafety(wanted);
          onSaved();
        });
      }}
    >
      {drafts.map((draft) => (
        <SourceFields
          key={draft.key}
          draft={draft}
          onChange={(to) => setDrafts((all) => all.map((d) => (d.key === to.key ? to : d)))}
          onRemove={() => setDrafts(drafts.filter((d) => d.key !== draft.key))}
        />
      ))}
      <div className="row">
        <button type="button" onClick={() => add('monitor')}>
          Add monitor
        </button>
        <button type="button" onClick={() => add('limit')}>Add limit</button>
        <button type="button" onClick={() => add('roof')}>
          Add roof
        </button>
      </div>
      <p className="muted">
        All enabled sources must report safe. Open the roof manually.
      </p>
      <label>
        Safe interval (min)
        <input
          type="number"
          inputMode="decimal"
          step="any"
          value={minutes}
          onChange={(e) => setMinutes(e.target.value)}
        />
      </label>
      <label className="check">
        <input type="checkbox" checked={warm} onChange={e => setWarm(e.target.checked)} />
        Warm on shutdown
      </label>
      {warm && <div className="equal-fields">
        <label>Warm to (°C)
          <input type="number" min={-100} max={50} value={to} onChange={e => setTo(e.target.value)} />
        </label>
        <label>Duration (s)
          <input type="number" min={1} max={7200} value={duration} onChange={e => setDuration(e.target.value)} />
        </label>
      </div>}
      <div className="row">
        <button type="submit" className="primary" disabled={sending || !wanted || !validWarm}>
          Save
        </button>
      </div>
      <Trouble error={error} />
    </form>
  );
}

/** Reads the settings, whose addresses only some may see. */
function Settings() {
  const [settings, setSettings] = useState<SafetySettings | null>(null);
  const [asked, setAsked] = useState(0);
  const { error, send } = useSend();
  useEffect(() => {
    void send(async () => setSettings(await getSafetySettings()));
    // `send` is another one each time
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [asked]);
  return settings ? (
    <SettingsForm key={JSON.stringify(settings)} settings={settings} onSaved={() => setAsked(asked + 1)} />
  ) : (
    <Trouble error={error} />
  );
}

/** What watches the weather and the roof, and what it says. */
export default function SafetyPage() {
  const { safety, loaded } = useRig();
  const mayConfigure = useMayConfigure();
  const mayOperate = useMayOperate();
  if (!safety || !loaded) return <p className="empty">Connecting…</p>;
  const { verdict, sources, blocked, acting, trouble } = safety;
  const doing = doingText(safety);
  const override = sources.some((s) => s.overridden_until_ms !== null);
  const good = verdict.is === 'safe' && !override;
  const roofOnly = verdict.is === 'unsafe' && !override && sources.some(s => s.enabled && s.kind === 'roof' && !s.permits)
    && sources.every(s => !s.enabled || s.permits || (s.kind === 'roof' && s.phase === 'unsafe' && !s.drill &&
      !s.failed_checks && ['closed', 'opening', 'closing'].includes(s.reading?.roof ?? '')));
  return (
    <div className="workspace safety">
      <section className="plan" aria-label="Safety now">
        <p className={`notice ${good ? 'notice-good' : verdict.is === 'unwatched' ? 'focus-stage' : 'notice-warning'}`}>
          {roofOnly ? (
            blocked ? 'Mount & lights blocked' : 'Lights blocked · Check roof'
          ) : <>
            {verdict.is === 'unsafe' && (knownUnsafe(safety) ? 'Unsafe. ' : 'Safety unconfirmed. ')}
            {override && verdict.is === 'safe' ? 'Override active' : VERDICTS[verdict.is]}
          </>}
        </p>
        {doing && (
          <p role={trouble ? 'alert' : 'status'} className={trouble ? 'command-error' : 'attention'}>
            {doing}.
          </p>
        )}
        {safety.mount_limit && <p className="attention">Mount limit · {safety.mount_limit}</p>}
        {blocked && !roofOnly && !doing?.includes(blocked) && <p className="attention">Mount blocked. {blocked}.</p>}
        {sources.map((source) => (
          <Source key={source.name} source={source} wait={acting} />
        ))}
      </section>
      {mayOperate && <Closing closes={sources.some((s) => s.enabled && s.closes)} wait={acting} />}
      {mayConfigure && safety.step !== 'opening' && (
        <details className="panel plan-settings" open={sources.length === 0}>
          <summary>Settings</summary>
          <Settings />
        </details>
      )}
    </div>
  );
}
