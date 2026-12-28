import { useEffect, useState } from 'react';
import {
  closeRoof,
  drillSafety,
  getSafetySettings,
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
  unwatched: 'Nothing watches the weather or the roof. A plan starts only if someone stays with the rig.',
  safe: 'Safe',
  settling: 'Safe again. Plans wait a little longer.',
  unsafe: 'Plans wait, and runs with lights are paused.',
};

/** Lets someone who can see the sky answer for a source. */
function Override({ source }: { source: SafetySourceState }) {
  const [minutes, setMinutes] = useState('');
  const { sending, error, send } = useSend();
  const until = source.overridden_until_ms;
  if (until !== null) {
    return (
      <div className="row">
        <p className="attention">Overridden until {new Date(until).toLocaleTimeString()}, whatever it says.</p>
        <button
          type="button"
          disabled={sending}
          onClick={() => void send(() => overrideSafety({ source: source.name, minutes: 0 }))}
        >
          End the override
        </button>
        <Trouble error={error} />
      </div>
    );
  }
  return (
    <details>
      <summary>Override</summary>
      <form
        className="row"
        aria-label={`Override ${source.name}`}
        onSubmit={(event) => {
          event.preventDefault();
          void send(() => overrideSafety({ source: source.name, minutes: Number(minutes) }));
        }}
      >
        <label>
          For how many minutes
          <input
            type="number"
            inputMode="numeric"
            min="1"
            max="720"
            value={minutes}
            onChange={(e) => setMinutes(e.target.value)}
          />
        </label>
        <button type="submit" disabled={sending || !(Number(minutes) > 0)}>
          I can see that it is safe
        </button>
      </form>
      <p className="muted">
        The rig then goes on whatever this source says{source.kind === 'roof' ? ', and the mount may move' : ''}. That
        ends after the time, and when the daemon restarts.
      </p>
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
      <p className="muted">
        This source then counts as not safe until the rig has done all of it: it gives up the frame under way
        {does}. That is real.
        {source.response === 'close' && ' You have to open the roof again yourself.'}
      </p>
      <button
        type="button"
        disabled={sending || wait}
        onClick={() => void send(() => drillSafety({ source: source.name }))}
      >
        Do it now
      </button>
      <Trouble error={error} />
    </details>
  );
}

/** Ends the night, or only shuts the roof. */
function Closing({ closes, wait }: { closes: boolean; wait: boolean }) {
  const { sending, error, send } = useSend();
  return (
    <section className="plan" aria-label="Close and shut down">
      {closes && (
        <details>
          <summary>Close the roof</summary>
          <p className="muted">
            Everything stops, the mount parks, and the roof closes once the mount says that it is parked. A plan waits
            until you open the roof again. Stop ends all of it, and stops the roof too.
          </p>
          <button type="button" disabled={sending || wait} onClick={() => void send(closeRoof)}>
            Park and close
          </button>
        </details>
      )}
      <details>
        <summary>Shut down</summary>
        <p className="muted">
          The plan and every run end, the mount parks{closes && ', the roof closes'} and the cameras stop cooling. The
          daemon goes on.
        </p>
        <button type="button" disabled={sending || wait} onClick={() => void send(shutDown)}>
          End the night
        </button>
      </details>
      <Trouble error={error} />
    </section>
  );
}

function Source({ source, wait }: { source: SafetySourceState; wait: boolean }) {
  const mayOperate = useMayOperate();
  const { text, attention } = sourceText(source);
  const words = (list: [string, string][], key: string) => list.find(([k]) => k === key)![1];
  return (
    <article>
      <h3>{source.name}</h3>
      <dl className="frame-facts">
        <div>
          <dt>{words(KINDS, source.kind)}</dt>
          <dd className={attention ? 'attention' : undefined}>{text}</dd>
        </div>
        {source.enabled && (
          <>
            <div>
              <dt>Why</dt>
              <dd>{source.reason}</dd>
            </div>
            <div>
              <dt>Last answer</dt>
              <dd>
                {source.answered_at_ms === null ? 'None yet' : new Date(source.answered_at_ms).toLocaleTimeString()}
              </dd>
            </div>
            <div>
              <dt>If it is not safe</dt>
              <dd>{words(RESPONSES, source.response)}</dd>
            </div>
            {source.kind === 'roof' && (
              <div>
                <dt>May be closed from here</dt>
                <dd>{source.closes ? 'Yes' : 'No'}</dd>
              </div>
            )}
          </>
        )}
      </dl>
      {mayOperate && source.enabled && <Override source={source} />}
      {mayOperate && source.enabled && source.response !== 'hold' && <Drill source={source} wait={wait} />}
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
  const test = async () => {
    setSaid(null);
    const { reading, problem, milliseconds } = await testSafety(source!);
    const text = reading ? `${readingText(reading)}, after ${milliseconds} ms` : (problem ?? 'It did not answer');
    setSaid({ text: `${text}.`, attention: !reading?.safe });
  };
  return (
    <fieldset className="setup-part" aria-label={draft.name || 'A source'}>
      <div className="row">
        <label>
          Name
          <input type="text" autoComplete="off" value={draft.name} onChange={(e) => change({ name: e.target.value })} />
        </label>
        <label>
          Kind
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
      <div className="row">
        <label>
          Alpaca server’s address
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
        <label>
          If it is not safe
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
        Watch it
      </label>
      <label className="check">
        <input type="checkbox" checked={draft.connect} onChange={(e) => change({ connect: e.target.checked })} />
        Connect the device if its server has not
      </label>
      {draft.kind === 'roof' && (
        <>
          <label className="check">
            <input type="checkbox" checked={draft.clears} onChange={(e) => change({ clears: e.target.checked })} />
            The telescope fits under it wherever it points
          </label>
          <label className="check">
            <input type="checkbox" checked={draft.closes} onChange={(e) => change({ closes: e.target.checked })} />
            PSF Capture may close it
          </label>
          {draft.closes && (
            <p className="muted">
              It then closes when a source asks for that, after a plan’s night, when you say so, and when the daemon
              dies. {draft.clears ? 'It does not wait for the mount.' : 'The mount has to say first that it is parked.'}
            </p>
          )}
          <label className="check">
            <input
              type="checkbox"
              checked={draft.simulated}
              onChange={(e) => change({ simulated: e.target.checked })}
            />
            It is a simulator, so it may close over a simulated mount
          </label>
        </>
      )}
      <label className="check">
        <input
          type="checkbox"
          checked={draft.timing === null}
          onChange={(e) => change({ timing: e.target.checked ? null : ownTiming(draft.kind) })}
        />
        Usual timing
      </label>
      {draft.timing && (
        <div className="row">
          {TIMINGS.map(([key, name]) => (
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
          {sending ? 'Asking…' : 'Try it'}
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
  const wanted = settingsOf(drafts, minutes);
  const add = (kind: SafetyKind) =>
    setDrafts([...drafts, newSource(kind, 1 + Math.max(-1, ...drafts.map((d) => d.key)))]);
  return (
    <form
      className="controls"
      aria-label="What watches the rig"
      onSubmit={(event) => {
        event.preventDefault();
        if (!wanted) return;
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
          Add a safety monitor
        </button>
        <button type="button" onClick={() => add('roof')}>
          Add a roof
        </button>
      </div>
      <p className="muted">
        A source is a device of an Alpaca server. ASCOM Remote serves a computer’s own ASCOM drivers as such. All of
        them have to be safe. The daemon keeps the mount still under a roof that is not open. It never opens one.
      </p>
      <label>
        Plans go on after it has been safe for, min
        <input
          type="number"
          inputMode="decimal"
          step="any"
          value={minutes}
          onChange={(e) => setMinutes(e.target.value)}
        />
      </label>
      <div className="row">
        <button type="submit" className="primary" disabled={sending || !wanted}>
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
  if (!safety || !loaded) return <p className="empty">Waiting for the daemon.</p>;
  const { verdict, sources, blocked, acting, trouble } = safety;
  const doing = doingText(safety);
  const good = verdict.is === 'safe';
  return (
    <div className="focus-page">
      <section className="plan" aria-label="Safety now">
        <p className={`notice ${good ? 'notice-good' : verdict.is === 'unwatched' ? 'focus-stage' : 'notice-warning'}`}>
          {verdict.is === 'unsafe' && (knownUnsafe(safety) ? 'Not safe. ' : 'Not known to be safe yet. ')}
          {VERDICTS[verdict.is]}
        </p>
        {doing && (
          <p role={trouble ? 'alert' : 'status'} className={trouble ? 'command-error' : 'attention'}>
            {doing}.
          </p>
        )}
        {blocked && !doing?.includes(blocked) && <p className="attention">The mount may not move. {blocked}.</p>}
        {sources.map((source) => (
          <Source key={source.name} source={source} wait={acting} />
        ))}
      </section>
      {mayOperate && <Closing closes={sources.some((s) => s.enabled && s.closes)} wait={acting} />}
      {mayConfigure && (
        <details className="plan-settings" open={sources.length === 0}>
          <summary>Settings</summary>
          <Settings />
        </details>
      )}
    </div>
  );
}
