import { useState } from 'react';
import { useRig, useRigStore } from '../hooks/useRig';

export default function SignInPage() {
  const store = useRigStore();
  const { session } = useRig();
  const [name, setName] = useState('');
  const [password, setPassword] = useState('');
  const [sending, setSending] = useState(false);
  const [error, setError] = useState<string | null>(null);

  if (!session?.accounts) {
    return (
      <p className="empty">
        This daemon has no accounts, so it answers only at its own computer&apos;s address. Add one there with{' '}
        <code>psf-capture users add</code>.
      </p>
    );
  }

  const submit = async () => {
    setSending(true);
    setError(null);
    try {
      await store.signIn({ name: name.trim(), password });
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
      setSending(false);
    }
  };

  return (
    <form
      className="sign-in"
      onSubmit={(event) => {
        event.preventDefault();
        void submit();
      }}
    >
      <h2>Sign in</h2>
      <label>
        Name
        <input
          autoComplete="username"
          autoCapitalize="none"
          autoCorrect="off"
          spellCheck={false}
          required
          value={name}
          onChange={(e) => setName(e.target.value)}
        />
      </label>
      <label>
        Password
        <input
          type="password"
          autoComplete="current-password"
          required
          value={password}
          onChange={(e) => setPassword(e.target.value)}
        />
      </label>
      <button type="submit" className="primary" disabled={sending}>
        {sending ? 'Signing in' : 'Sign in'}
      </button>
      {error && (
        <p className="command-error" role="alert">
          {error}
        </p>
      )}
      <p className="muted">
        On a device that is signed in, Add a phone at the foot of Devices shows a code to scan instead.
      </p>
    </form>
  );
}
