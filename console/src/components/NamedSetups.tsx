import { useNavigate } from 'react-router-dom';
import type { useNamedSetups } from '../hooks/useNamedSetups';
import { useSend } from '../hooks/useSend';
import SetupCompare from './SetupCompare';

type Catalog = ReturnType<typeof useNamedSetups>;

export default function NamedSetups({ catalog: c, busy, lock }: {
  catalog: Catalog; busy: boolean; lock: (value: boolean) => void;
}) {
  const op = useSend();
  const navigate = useNavigate();
  if (c.error) return <p role="alert" className="command-error">{c.error}</p>;
  if (!c.book) return null;

  const apply = () => void op.send(async () => {
    lock(true);
    try {
      if (c.confirm === 'remove') await c.remove();
      if (c.confirm === 'switch') {
        await c.activate();
        void navigate('/devices');
      }
    } finally { lock(false); }
  });
  return (
    <section className="panel saved-setups controls" aria-label="Saved setups">
      <fieldset disabled={busy || op.sending}>
        {c.editing ? (
          <>
            <div className="row saved-edit">
              {c.editing === 'create'
                ? <label>Setup name<input form="equipment-form" maxLength={60} value={c.name} required
                    onChange={event => c.rename(event.target.value)} /></label>
                : <strong>Editing · {c.name}</strong>}
              <button type="submit" form="equipment-form" className="primary">{c.submit}</button>
              <button type="button" onClick={c.cancel}>Cancel</button>
            </div>
            <p className="muted">No reconnect</p>
          </>
        ) : (
          <>
            <div className="row">
              <label>Saved setup
                <select aria-label="Saved setup" value={c.selection} onChange={event => { op.clear(); c.pick(event.target.value); }} disabled={!c.book.profiles.length}>
                  <option value="">{c.book.profiles.length ? 'Select setup' : 'None saved'}</option>
                  {c.book.profiles.map(p => <option key={p.name} value={p.name}>{p.name}</option>)}
                </select>
              </label>
              <button type="button" onClick={() => c.begin(true)}>Save as</button>
            </div>
            {c.selected && (
              <>
                <SetupCompare current={c.current} saved={c.selected.setup} />
                {c.confirm ? (
                  <div className="setup-confirm">
                    <p>{c.confirm === 'remove' ? `Remove ${c.selection}?` : `Reconnect with ${c.selection}?`}</p>
                    {c.confirm === 'switch' && c.dirty && <p className="attention">Unsaved edits will be lost.</p>}
                    <div className="row">
                      <button type="button" className={c.confirm === 'switch' ? 'primary' : 'abort-button'} onClick={apply}>
                        {c.confirm === 'switch' ? 'Switch rig' : 'Remove setup'}
                      </button>
                      <button type="button" onClick={() => { op.clear(); c.ask(undefined); }}>Cancel</button>
                    </div>
                  </div>
                ) : (
                  <div className="row">
                    <button type="button" className="primary" disabled={c.same} onClick={() => c.ask('switch')}>Switch</button>
                    <button type="button" onClick={() => c.begin(false)}>Edit</button>
                    <button type="button" onClick={() => c.ask('remove')}>Remove</button>
                  </div>
                )}
              </>
            )}
            {c.message && <p role="status">{c.message}</p>}
          </>
        )}
      </fieldset>
      {op.error && c.confirm && <p role="alert" className="command-error">{op.error}</p>}
    </section>
  );
}
