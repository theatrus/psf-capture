import { useEffect, useRef, useState } from 'react';
import { localCopies, type LocalCopies, type CopyCommand } from '../api/client';
import type { DirectorState } from '../api/types';
import { planEnded } from '../plan';
import { useSend } from '../hooks/useSend';
import { count, size, when } from '../storageFormat';

export default function UploadStorage({ director, expanded = false }: { director: DirectorState; expanded?: boolean }) {
  const [open, setOpen] = useState(expanded);
  return (
    <details className="panel controls upload-storage" open={open} onToggle={event => setOpen(event.currentTarget.open)}>
      <summary>Local copies</summary>
      {open && <Copies director={director} />}
    </details>
  );
}

function Copies({ director }: { director: DirectorState }) {
  const [page, setPage] = useState<LocalCopies | null>(null);
  const [reviewing, setReviewing] = useState(false);
  const [confirming, setConfirming] = useState(false);
  const [selected, setSelected] = useState<number[]>([]);
  const [cursors, setCursors] = useState<number[]>([]);
  const [expired, setExpired] = useState(false);
  const [loadError, setLoadError] = useState('');
  const confirmation = useRef<HTMLElement>(null);
  const { sending, error, send } = useSend();

  useEffect(() => {
    let current = true;
    void localCopies().then(status => {
      if (current) setPage(status);
    }).catch(e => { if (current) setLoadError(String(e)); });
    return () => { current = false; };
  }, []);

  useEffect(() => {
    if (!page?.review) return;
    const timer = setTimeout(() => { setExpired(true); setConfirming(false); }, 120_000);
    return () => clearTimeout(timer);
  }, [page?.review]);

  useEffect(() => {
    if (confirming) confirmation.current?.scrollIntoView?.({ block: 'nearest' });
  }, [confirming]);

  const change = (command?: CopyCommand, path: number[] = []) => {
    setSelected([]);
    setConfirming(false);
    setReviewing(false);
    setExpired(false);
    setLoadError('');
    void send(async () => {
      try {
        const status = await localCopies(command);
        setPage(status);
        setCursors(path);
        setReviewing(command?.action === 'review');
      } catch (e) {
        // A lost reply can follow a completed removal. Never reuse a review.
        setPage(await localCopies().catch(() => null));
        throw e;
      }
    });
  };
  const review = (path: number[]) => change({ action: 'review', after: path.at(-1) ?? 0 }, path);
  const held = director.run && !planEnded(director.run.stage) ? 'Stop the plan first'
    : director.uploads.waiting ? 'Finish uploads first' : '';
  const items = page?.entries ?? [];
  const chosen = items.filter(row => selected.includes(row.issued));
  const available = items.filter(row => !row.problem).map(row => row.issued);
  const total = size(chosen.reduce((sum, row) => sum + row.bytes, 0));
  const pending = page?.interrupted;
  const blocked = sending || !!held;
  const next = page?.next;
  const token = page?.review;
  return (
    <div className="copy-controls">
      {page && !confirming && !pending && <>
        <div className="row">
          <label>Keep
            <select value={page.keep_days ?? 0} disabled={sending || !director.link}
              onChange={e => change({ action: 'policy', days: Number(e.target.value) })}>
              <option value={0}>Keep all</option>
              {[7, 30, 90, 365].map(days => <option key={days} value={days}>{days} days</option>)}
            </select>
          </label>
          {page.keep_days &&
            <button type="button" onClick={() => review([])} disabled={blocked}>Review</button>}
        </div>
        <p className="muted">Guard uploads only. Removal is manual.</p>
      </>}
      {page && !confirming && <>
        {held && (pending || page.keep_days) && <p role="status">{held}</p>}
        {pending && <section className="storage-preview" aria-label="Interrupted removal">
          <h3>Check removal · #{pending.issued}</h3>
          <p>{when(pending.at_ms)} · Read only</p>
          <button type="button" disabled={blocked}
            onClick={() => change({ action: 'recheck', ticket: pending.ticket })}>Recheck</button>
        </section>}
        {!sending && !!page.removed && <p role="status">Removed · {count(page.removed)} · {size(page.bytes)}</p>}
        {!sending && page.outcome && <p role="status">{page.outcome === 'missing' ? 'File missing' : 'File kept'}</p>}
      </>}
      {sending && <p role="status">Working…</p>}
      {(error || loadError) && <p role="alert">{error || loadError}</p>}
      {!page && !sending && <button type="button" onClick={() => change()}>Refresh</button>}
      {reviewing && !confirming && (
        expired ? <p role="status">Expired · Review again</p>
          : <section className="copy-review" aria-label="Uploaded copies">
            {!items.length ? <p role="status">No eligible copies</p> : <>
              <div className="row">
                {!!available.length && <button type="button"
                  onClick={() => setSelected(selected.length === available.length ? [] : available)}>
                  {selected.length === available.length ? 'Clear' : 'Select all'}
                </button>}
                <span>{count(chosen.length)} · {total}</span>
              </div>
              {items.map(row => <label className="copy-file" key={row.issued}>
                <input type="checkbox" disabled={!!row.problem || blocked}
                  aria-label={`Select #${row.issued}`} checked={selected.includes(row.issued)}
                  onChange={e => setSelected(e.target.checked ? [...selected, row.issued] : selected.filter(n => n !== row.issued))} />
                <span>
                  #{row.issued} · {row.file.split('/').at(-1)}
                  <small>Uploaded {when(row.uploaded_at_ms)} · {size(row.bytes)}{row.problem && ` · ${row.problem}`}</small>
                </span>
              </label>)}
            </>}
            <div className="row">
              {!!cursors.length && <button type="button" disabled={blocked} onClick={() => review(cursors.slice(0, -1))}>Back</button>}
              {next != null && <button type="button" disabled={blocked} onClick={() => review([...cursors, next])}>Next</button>}
              {token && <button type="button" disabled={blocked || !chosen.length}
                onClick={() => setConfirming(true)}>Remove selected</button>}
            </div>
          </section>
      )}
      {confirming && token && <section className="storage-preview" ref={confirmation} aria-label="Confirm removal">
        <h3>Remove {count(chosen.length)} · {total}?</h3>
        <p>Permanent. Check your Guard backup first.</p>
        <ul>{chosen.map(row => <li key={row.issued}>#{row.issued} · {row.file}</li>)}</ul>
        {held && <p role="status">{held}</p>}
        <div className="row">
          <button type="button" disabled={sending} onClick={() => setConfirming(false)}>Cancel</button>
          <button type="button" className="danger" disabled={blocked}
            onClick={() => change({ action: 'remove', review: token, issued: selected })}>Remove local</button>
        </div>
      </section>}
    </div>
  );
}
