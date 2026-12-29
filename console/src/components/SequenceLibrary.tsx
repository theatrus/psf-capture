import { useState } from 'react';
import { deleteSequence, saveSequence } from '../api/client';
import type { ExposureRequest, SavedSequence } from '../api/types';
import { useRig } from '../hooks/useRig';
import { useSend } from '../hooks/useSend';

export default function SequenceLibrary({ name, request, valid, rename, load }: {
  name: string;
  request: ExposureRequest;
  valid: boolean;
  rename: (name: string) => void;
  load: (sequence: SavedSequence) => void;
}) {
  const { sequences } = useRig();
  const [selected, select] = useState('');
  const [confirm, ask] = useState('');
  const [note, setNote] = useState('');
  const { send, sending, error } = useSend();
  const saved = sequences.find(s => s.name === selected);
  const key = name.trim();
  const exists = sequences.find(s => s.name === key);
  const mismatch = saved && saved.request.camera !== request.camera;
  return (
    <details className="library">
      <summary>Saved sequences{sequences.length > 0 && ` · ${sequences.length}`}</summary>
      <div className="controls">
        {sequences.length > 0 && <>
          <label>
            Sequence
            <select value={saved?.name ?? ''} onChange={e => { select(e.target.value); ask(''); setNote(''); }}>
              <option value="">Choose…</option>
              {sequences.map(s => <option key={s.name} value={s.name}>{s.name}</option>)}
            </select>
          </label>
          {mismatch && <p className="command-error">Select camera {saved.request.camera}</p>}
          <div className="row">
            <button type="button" disabled={!saved || mismatch || sending} onClick={() => {
              if (saved) { load(saved); ask(''); setNote('Draft loaded'); }
            }}>Load</button>
            <button type="button" disabled={!saved || sending} onClick={() => {
              if (!saved) return;
              if (confirm !== saved.name) { ask(saved.name); return; }
              void send(async () => {
                await deleteSequence(saved.name);
                select('');
                ask('');
                setNote('Sequence deleted');
              });
            }}>{saved && confirm === saved.name ? 'Confirm delete' : 'Delete'}</button>
          </div>
        </>}
        <div className="library-save">
          <label>
            Sequence name
            <input value={name} maxLength={64} onChange={e => { rename(e.target.value); setNote(''); ask(''); }} />
          </label>
          <button type="button" disabled={!valid || !key || sending || (!!exists && exists.request.camera !== request.camera)}
            onClick={() => void send(async () => {
              setNote('');
              await saveSequence({ name: key, request });
              select(key);
              ask('');
              setNote('Sequence saved');
            })}>
            {exists ? 'Update' : 'Save'}
          </button>
        </div>
        {exists && exists.request.camera !== request.camera && <p className="command-error">Choose another name</p>}
        {error ? <p role="alert" className="command-error">{error}</p> : note && <p aria-live="polite">{note}</p>}
      </div>
    </details>
  );
}
