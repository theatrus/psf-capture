import { useEffect, useState } from 'react';
import { endSession, listSessions } from '../api/client';
import type { SignedInDevice } from '../api/types';

const message = (e: unknown) => e instanceof Error ? e.message : 'Check connection';

export default function SignIns() {
  const [devices, setDevices] = useState<SignedInDevice[]>();
  const [confirm, setConfirm] = useState<string>();
  const [pending, setPending] = useState(false);
  const [error, setError] = useState('');
  useEffect(() => {
    let open = true;
    listSessions().then(
      list => { if (open) setDevices(list); },
      (e: unknown) => { if (open) setError(message(e)); },
    );
    return () => { open = false; };
  }, []);
  const signOut = async (id: string) => {
    setError('');
    setPending(true);
    try {
      setDevices(await endSession(id));
      setConfirm(undefined);
    } catch (e) {
      setError(message(e));
    } finally {
      setPending(false);
    }
  };
  return (
    <section className="sign-ins" aria-label="Sign-ins" aria-busy={pending}>
      {!devices && !error && <span role="status">Loading…</span>}
      {devices?.map(device => (
        <div className="session-row" key={device.id}>
          <div>
            <strong>{device.client}</strong>
            <div className="muted">{new Date(device.started_at_ms).toLocaleString()}</div>
          </div>
          {device.current ? <span className="muted">This device</span> :
            confirm === device.id ? <div className="row">
              <button type="button" disabled={pending} onClick={() => setConfirm(undefined)}>Cancel</button>
              <button type="button" disabled={pending} className="danger"
                onClick={() => void signOut(device.id)}>{pending ? 'Ending…' : 'Confirm'}</button>
            </div> :
              <button type="button" disabled={pending} onClick={() => setConfirm(device.id)}
                aria-label={'Sign out ' + device.client}>Sign out</button>}
        </div>
      ))}
      {error && <p className="command-error" role="alert">{error}</p>}
    </section>
  );
}
