import { useState } from 'react';
import { useRig, useRigStore } from '../hooks/useRig';
import AddPhone from './AddPhone';

/** Who is signed in, and the way out. Nothing on a daemon without accounts. */
export default function AccountLine() {
  const store = useRigStore();
  const { session } = useRig();
  const [adding, setAdding] = useState(false);
  const [error, setError] = useState<string | null>(null);
  if (!session?.name) return null;
  return (
    <footer className="account-line">
      <span className="muted">
        Signed in as {session.name}
        {session.role === 'view' && ', who may watch but not operate'}
      </span>
      <div className="row">
        <button type="button" aria-expanded={adding} onClick={() => setAdding(!adding)}>
          Add a phone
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
      {adding && <AddPhone name={session.name} onClose={() => setAdding(false)} />}
    </footer>
  );
}
