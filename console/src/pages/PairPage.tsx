import { useEffect, useRef, useState } from 'react';
import { Link, useNavigate, useParams } from 'react-router-dom';
import { useRigStore } from '../hooks/useRig';

/** Where a scanned code lands: signs this device in, then shows the rig. */
export default function PairPage() {
  const store = useRigStore();
  const navigate = useNavigate();
  const { code = '' } = useParams();
  const [error, setError] = useState<string | null>(null);
  // the code works once, so it must be sent once
  const sent = useRef(false);

  useEffect(() => {
    if (sent.current) return;
    sent.current = true;
    store.signIn({ code }).then(
      () => navigate('/devices', { replace: true }),
      (e: unknown) => setError(e instanceof Error ? e.message : String(e)),
    );
  }, [store, navigate, code]);

  if (!error) return <p className="empty">Signing this device in.</p>;
  return (
    <div className="sign-in">
      <p className="command-error" role="alert">
        {error}
      </p>
      <p>
        Show a new code on the other device and scan that, or <Link to="/devices">go on without one</Link>.
      </p>
    </div>
  );
}
