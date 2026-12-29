import { useEffect, useState } from 'react';
import { getLiveAccess, setLiveAccess } from '../api/client';
import type { LiveGrant, LiveStatus } from '../api/types';
import { useSend } from '../hooks/useSend';

function AccessForm() {
  const [status, setStatus] = useState<LiveStatus>();
  const [problem, setProblem] = useState<string>();
  const [draft, setDraft] = useState<{ original: string; users: LiveGrant[] }>();
  const { send, sending, error } = useSend();

  useEffect(() => {
    if (sending) return;
    let closed = false;
    let timer: ReturnType<typeof setTimeout>;
    const refresh = async () => {
      try {
        const next = await getLiveAccess();
        if (!closed) {
          setStatus(next);
          setProblem(undefined);
        }
      } catch (e) {
        if (!closed) setProblem(e instanceof Error ? e.message : String(e));
      }
      if (!closed) timer = setTimeout(() => void refresh(), 5000);
    };
    void refresh();
    return () => {
      closed = true;
      clearTimeout(timer);
    };
  }, [sending]);

  if (!status?.access) return <p className="muted">{problem ?? (status ? 'Pair with Guard first.' : 'Connecting…')}</p>;
  const { access, connected, url } = status;
  const original = JSON.stringify(access);
  const users = draft?.users ?? access.users;
  const change = (next: LiveGrant[]) => setDraft({ original: draft?.original ?? original, users: next });
  const edit = (at: number, grant: LiveGrant) => change(users.map((user, i) => i === at ? grant : user));
  const names = users.map(user => user.username.trim());
  const changed = draft && draft.original !== original;
  const duplicate = names.length !== new Set(names).size;
  const save = !!draft && !sending && !changed && !problem && !duplicate && names.every(Boolean)
    && (!!url || !names.length);
  const state = connected ? 'Connected' : !access.users.length ? 'Off' : status.problem ? 'Offline' : 'Connecting…';

  return (
    <form className="controls" aria-label="Live access" onSubmit={event => {
      event.preventDefault();
      if (save) void send(async () => {
        const next = users.map((user, i) => ({ ...user, username: names[i] }));
        setStatus(await setLiveAccess({ ...access, users: next }));
        setDraft(undefined);
      });
    }}>
      <div className="row">
        <strong role="status" className={connected ? 'safety-safe' : undefined}>{state}</strong>
        {connected && url && <a className="setup-link" href={url} target="_blank" rel="noopener noreferrer">Open Live</a>}
      </div>
      {(problem || status.problem) && <p className="attention" role="alert">{problem ?? status.problem}</p>}
      {url && <p className="muted">Use exact Guard names. Read-only users can only view.</p>}
      {users.map((user, i) => (
        <div className="live-grant" key={i}>
          <label>Guard user
            <input type="text" autoComplete="off" autoCapitalize="none" spellCheck="false"
              required maxLength={128} value={user.username} disabled={sending}
              onChange={event => edit(i, { ...user, username: event.target.value })} />
          </label>
          <label>Role
            <select disabled={sending} value={user.role}
              onChange={event => edit(i, { ...user, role: event.target.value === 'operate' ? 'operate' : 'view' })}>
              <option value="view">View</option>
              <option value="operate">Operate</option>
            </select>
          </label>
          <button type="button" disabled={sending} onClick={() => change(users.filter((_, at) => at !== i))}>
            Remove
          </button>
        </div>
      ))}
      {duplicate && <p className="attention" role="alert">Duplicate name</p>}
      {changed && <p className="attention" role="alert">Access changed. Reset to reload.</p>}
      {!users.length && !!access.users.length && <p className="attention">Saving turns Live off.</p>}
      <div className="row">
        {url && <button type="button" disabled={sending || users.length >= 64}
          onClick={() => change([...users, { username: '', role: 'view' }])}>Add user</button>}
        {draft && <>
          <button type="submit" className="primary" disabled={!save}>{sending ? 'Saving…' : 'Save'}</button>
          <button type="button" disabled={sending} onClick={() => setDraft(undefined)}>Reset</button>
        </>}
      </div>
      {error && <p className="command-error" role="alert">{error}</p>}
    </form>
  );
}

export default function LiveAccessPanel() {
  const [open, setOpen] = useState(false);
  return (
    <details className="panel plan-settings" onToggle={event => setOpen(event.currentTarget.open)}>
      <summary>Live access</summary>
      {open && <AccessForm />}
    </details>
  );
}
