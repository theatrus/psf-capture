import { useEffect, useRef, useState } from 'react';
import { focusFiles, manageFocusFiles } from '../api/client';
import type { FocusCleanup, FocusFilePage } from '../api/types';
import { useMayConfigure } from '../hooks/useRig';
import { useSend } from '../hooks/useSend';

const size = (bytes: number) => {
  if (!bytes) return '0 B';
  const units = ['B', 'KiB', 'MiB', 'GiB', 'TiB'];
  const unit = Math.min(units.length - 1, Math.max(0, Math.floor(Math.log2(bytes) / 10)));
  return `${Number((bytes / 1024 ** unit).toFixed(1))} ${units[unit]}`;
};

const count = (n: number) => `${n} frame${n === 1 ? '' : 's'}`;
const when = (ms: number) => new Date(ms).toLocaleString(undefined, { dateStyle: 'medium', timeStyle: 'short' });

export default function FocusStorage() {
  const mayChange = useMayConfigure();
  const confirmation = useRef<HTMLElement>(null);
  const [page, setPage] = useState<FocusFilePage | null>(null);
  const [cursors, setCursors] = useState<number[]>([]);
  const [selected, setSelected] = useState<number[]>([]);
  const [preview, setPreview] = useState<FocusCleanup | null>(null);
  const [message, setMessage] = useState('');
  const { sending, error, send, clear } = useSend();

  useEffect(() => {
    if (!preview) return;
    confirmation.current?.scrollIntoView?.({ block: 'nearest' });
    const wait = Math.max(0, (preview.expires_at_ms ?? Date.now()) - Date.now());
    const timer = setTimeout(() => {
      setPreview(null);
      setMessage('Preview expired. Check again.');
    }, wait);
    return () => clearTimeout(timer);
  }, [preview]);

  const older = page?.before;
  const reset = () => { setPreview(null); setMessage(''); clear(); };
  const load = (path: number[]) => {
    if (sending) return;
    reset();
    setSelected([]);
    void send(async () => {
      const result = await focusFiles(path.at(-1));
      setPage(result);
      setCursors(path);
    });
  };
  const update = (items: FocusCleanup['runs']) => {
    setPage(old => old && { ...old, runs: old.runs.map(row => items.find(r => r.id === row.id) ?? row) });
  };
  const protect = (run: number, protected_: boolean) => {
    reset();
    void send(async () => {
      const result = await manageFocusFiles({ action: 'protect', run, protected: protected_ });
      update(result.runs);
      setSelected(old => old.filter(id => id !== run));
    });
  };
  const check = () => {
    reset();
    void send(async () => {
      const result = await manageFocusFiles({ action: 'preview', runs: selected });
      setPreview(result);
    });
  };
  const remove = () => {
    if (!preview?.preview) return;
    const token = preview.preview;
    setPreview(null);
    setSelected([]);
    void send(async () => {
      const done = await manageFocusFiles({ action: 'remove', preview: token });
      update(done.runs);
      setMessage(`Removed · ${count(done.frames)} · ${size(done.bytes)}`);
    });
  };

  return (
    <details className="panel controls focus-storage"
      onToggle={event => { if (event.currentTarget.open) load([]); else reset(); }}>
      <summary>Focus files</summary>
      {mayChange && preview ? (
        <section ref={confirmation} className="storage-preview" aria-label="Cleanup preview">
          <h3>Remove {count(preview.frames)} · {size(preview.bytes)}?</h3>
          <p>Permanent. Reports and journal stay.</p>
          <ul>{preview.runs.map(row =>
            <li key={row.id}>{row.folder} · {count(row.frames)}</li>)}</ul>
          {preview.expires_at_ms && <p className="muted">Expires {when(preview.expires_at_ms)}</p>}
          <div className="row">
            <button type="button" onClick={reset} disabled={sending}>Cancel</button>
            <button type="button" className="danger" onClick={remove} disabled={sending}>Remove frames</button>
          </div>
        </section>
      ) : (
        <>
          <div className="row">
            <button type="button" onClick={() => load(cursors)} disabled={sending}>Refresh</button>
            {cursors.length > 0 &&
              <button type="button" onClick={() => load(cursors.slice(0, -1))} disabled={sending}>Newer</button>}
            {older != null &&
              <button type="button" onClick={() => load([...cursors, older])} disabled={sending}>Older</button>}
            {mayChange && !!page?.runs.length &&
              <button type="button" onClick={check} disabled={sending || !selected.length}>
                Preview{selected.length ? ` (${selected.length})` : ''}
              </button>}
          </div>
          {page && !page.runs.length && <p className="muted">No saved sweeps</p>}
          {page?.runs.map(row =>
            <div key={row.id} className="storage-row">
              {mayChange && <input type="checkbox" disabled={sending || !!row.blocked} checked={selected.includes(row.id)}
                aria-label={`Select run ${row.id}`} onChange={e => {
                  reset();
                  setSelected(e.target.checked ? [...selected, row.id] : selected.filter(n => n !== row.id));
                }} />}
              <div>
                <strong>#{row.id} · {when(row.started_at_ms)}</strong>
                <p>{row.camera} · {count(row.frames)} · {size(row.bytes)}</p>
                {row.blocked && <p className="muted">{row.blocked}</p>}
                {row.problem && <p className="command-error" role="alert">{row.problem}</p>}
              </div>
              {mayChange && row.frames > 0 && row.blocked !== 'Check files' &&
                <button type="button" disabled={sending} onClick={() => protect(row.id, !row.protected)}>
                  {row.protected ? 'Unprotect' : 'Protect'}
                </button>}
            </div>)}
        </>
      )}
      {sending && <p role="status">Working…</p>}
      {!sending && message && <p role="status">{message}</p>}
      {error && <p className="command-error" role="alert">{error}</p>}
    </details>
  );
}
