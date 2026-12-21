import { QRCodeSVG } from 'qrcode.react';
import { useEffect, useRef, useState } from 'react';
import { makePairingCode } from '../api/client';
import type { PairingCode } from '../api/types';
import { pairingLink } from '../pairing';

/** Shows a code that signs a phone in to the account in use here. */
export default function AddPhone({ name, onClose }: { name: string; onClose: () => void }) {
  const [code, setCode] = useState<PairingCode | null>(null);
  const [ended, setEnded] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [wanted, setWanted] = useState(1);
  const panel = useRef<HTMLElement>(null);

  useEffect(() => {
    let current = true;
    makePairingCode().then(
      (made) => current && setCode(made),
      (e: unknown) => current && setError(e instanceof Error ? e.message : String(e)),
    );
    return () => {
      current = false;
    };
  }, [wanted]);

  // it opens at the foot of the page, and grows when the code comes
  useEffect(() => {
    void panel.current?.scrollIntoView({ block: 'nearest' });
  }, [code, error]);

  useEffect(() => {
    if (!code) return;
    const timer = setTimeout(() => setEnded(true), code.seconds * 1000);
    return () => clearTimeout(timer);
  }, [code]);

  const renew = () => {
    setCode(null);
    setEnded(false);
    setError(null);
    setWanted((n) => n + 1);
  };

  const link = code && pairingLink(code, window.location);
  return (
    <section ref={panel} className="add-phone" aria-label="Add a phone">
      {error ? (
        <p className="command-error" role="alert">
          {error}
        </p>
      ) : ended ? (
        <p role="status">This code has run out.</p>
      ) : !code ? (
        <p className="muted">Making a code.</p>
      ) : !link ? (
        <p>
          This daemon serves its own computer only. To let a phone in, start it with{' '}
          <code>--listen 0.0.0.0:7340</code>.
        </p>
      ) : (
        <>
          <QRCodeSVG value={link} size={240} level="M" marginSize={4} title="Code for the phone" />
          <p>
            Scan this with the phone&apos;s camera. It signs one phone in as {name}, within{' '}
            {Math.round(code.seconds / 60)} minutes.
          </p>
          <p className="muted">The phone opens {link.split('#')[0]}</p>
        </>
      )}
      <div className="row">
        {(error || ended) && (
          <button type="button" className="primary" onClick={renew}>
            New code
          </button>
        )}
        <button type="button" onClick={onClose}>
          Close
        </button>
      </div>
    </section>
  );
}
