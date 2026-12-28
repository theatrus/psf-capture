import { useEffect, useState } from 'react';
import { getSafetySettings, overrideSafety, setSafety, testSafety } from '../api/client';
import type { SafetyKind, SafetySettings, SafetySourceState, SafetyState } from '../api/types';
import { useMayConfigure, useMayOperate, useRig } from '../hooks/useRig';
import { useSend } from '../hooks/useSend';
import {
  KINDS,
  knownUnsafe,
  newSource,
  ownTiming,
  readingText,
  RESPONSES,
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
  const until = source.overridden_until_ms;
  if (until !== null) {
    return (
      <div className="row">
        <p className="attention">Ignored until {new Date(until).toLocaleTimeString()}</p>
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
        <button type="submit" className="caution" disabled={sending || !(Number(minutes) > 0)}>
          Override source
        </button>
      </form>
      <p className="attention">
        Verify safety in person. Readings ignored until timeout or daemon restart.
        {source.kind === 'roof' && ' The mount may move under a closed roof.'}
      </p>
      <Trouble error={error} />
    </details>
  );
}

function Source({ source }: { source: SafetySourceState }) {
  const mayOperate = useMayOperate();
  const { text, attention } = sourceText(source);
  const words = (list: [string, string][], key: string) => list.find(([k]) => k === key)![1];
  return (
    <article className="panel controls">
      <h3>{source.name}</h3>
      <dl className="frame-facts">
        <div>
          <dt>{words(KINDS, source.kind)}</dt>
          <dd className={attention ? 'attention' : undefined}>{text}</dd>
        </div>
        {source.enabled && (
          <>
            <div>
              <dt>Reason</dt>
              <dd>{source.reason}</dd>
            </div>
            <div>
              <dt>Last response</dt>
              <dd>
                {source.answered_at_ms === null ? 'Never' : new Date(source.answered_at_ms).toLocaleTimeString()}
              </dd>
            </div>
            <div>
              <dt>When unsafe</dt>
              <dd>{words(RESPONSES, source.response)}</dd>
            </div>
          </>
        )}
      </dl>
      {mayOperate && source.enabled && <Override source={source} />}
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
            onChange={(e) => change({ kind: e.target.value as SafetyKind, timing: null })}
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
        <label>
          When unsafe
          <select
            value={draft.response}
            onChange={(e) => change({ response: e.target.value as SourceDraft['response'] })}
          >
            {RESPONSES.map(([response, name]) => (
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
      <label className="check">
        <input type="checkbox" checked={draft.connect} onChange={(e) => change({ connect: e.target.checked })} />
        Auto-connect
      </label>
      {draft.kind === 'roof' && (
        <label className="check">
          <input type="checkbox" checked={draft.clears} onChange={(e) => change({ clears: e.target.checked })} />
          Telescope clears roof in all positions
        </label>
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
  const wanted = settingsOf(drafts, minutes);
  const add = (kind: SafetyKind) =>
    setDrafts([...drafts, newSource(kind, 1 + Math.max(-1, ...drafts.map((d) => d.key)))]);
  return (
    <form
      className="controls"
      aria-label="Safety settings"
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
          Add monitor
        </button>
        <button type="button" onClick={() => add('roof')}>
          Add roof
        </button>
      </div>
      <p className="muted">
        All enabled Alpaca sources must report safe. A closed roof blocks mount movement.
      </p>
      <label>
        Resume delay (min safe)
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
  if (!safety || !loaded) return <p className="empty">Connecting…</p>;
  const { verdict, sources, blocked } = safety;
  const good = verdict.is === 'safe';
  return (
    <div className="workspace safety">
      <section className="plan" aria-label="Safety now">
        <p className={`notice ${good ? 'notice-good' : verdict.is === 'unwatched' ? 'focus-stage' : 'notice-warning'}`}>
          {verdict.is === 'unsafe' && (knownUnsafe(safety) ? 'Unsafe. ' : 'Safety unconfirmed. ')}
          {VERDICTS[verdict.is]}
        </p>
        {blocked && <p className="attention">Mount blocked. {blocked}.</p>}
        {sources.map((source) => (
          <Source key={source.name} source={source} />
        ))}
      </section>
      {mayConfigure && (
        <details className="panel plan-settings" open={sources.length === 0}>
          <summary>Settings</summary>
          <Settings />
        </details>
      )}
    </div>
  );
}
