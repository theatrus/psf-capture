import { useState } from 'react';
import { useRig, useRigStore } from '../hooks/useRig';
import SignIns from './SignIns';
import AddPhone from './AddPhone';

/** Who is signed in, and the way out. Nothing on a daemon without accounts. */
export default function AccountLine() {
  const store = useRigStore();
  const { session } = useRig();
  const [panel, setPanel] = useState<'pair' | 'sessions' | null>(null);
  const [error, setError] = useState<string | null>(null);
  if (!session?.name) return null;
  if (session.live) return (
    <footer className="account-line">
      <span>PSF Guard · {session.name} · {session.role === 'operate' ? 'Operate' : 'View only'}</span>
      <a className="setup-link" href="../../../">Open Guard</a>
    </footer>
  );
  return (
    <footer className="account-line">
      <span className="muted">
        Signed in as {session.name}
        {session.role === 'view' && ' · View only'}
      </span>
      <div className="row">
        <button type="button" aria-expanded={panel === 'sessions'}
          onClick={() => setPanel(panel === 'sessions' ? null : 'sessions')}>Sign-ins</button>
        <button type="button" aria-expanded={panel === 'pair'} onClick={() => setPanel(panel === 'pair' ? null : 'pair')}>
          Pair phone
        </button>
        <button
          type="button"
          onClick={() => {
            setError(null);
            store.signOut().catch((e: unknown) => setError(e instanceof Error ? e.message : String(e)));
          }}
        >
          Sign out
        </button>
      </div>
      {error && (
        <p className="command-error" role="alert">
          {error}
        </p>
      )}
      {panel === 'sessions' && <SignIns key={session.name} />}
      {panel === 'pair' && <AddPhone name={session.name} onClose={() => setPanel(null)} />}
    </footer>
  );
}
