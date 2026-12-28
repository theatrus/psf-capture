import { OctagonX } from 'lucide-react';
import { useState } from 'react';
import { stopMotion } from '../api/client';

type Result = { ok: boolean; text: string };

/** Stops every mount and focuser and ends every exposure. On every page, and never disabled: a
 *  second press sends a second stop. */
export default function StopButton() {
  const [sending, setSending] = useState(0);
  const [result, setResult] = useState<Result | null>(null);

  const stop = async () => {
    setSending((n) => n + 1);
    setResult(null);
    try {
      const stopped = await stopMotion();
      setResult({
        ok: true,
        text: stopped.length ? `Stopped: ${stopped.join(', ')}` : 'Nothing to stop',
      });
    } catch (e) {
      setResult({ ok: false, text: e instanceof Error ? e.message : String(e) });
    } finally {
      setSending((n) => n - 1);
    }
  };

  return (
    <>
      <button
        type="button"
        className="stop-button"
        title="Stop every mount and focuser, end every exposure, and stop a roof that is being closed"
        onClick={() => void stop()}
      >
        <OctagonX size={20} aria-hidden="true" />
        {sending > 0 ? 'Stopping' : 'Stop'}
      </button>
      {result && (
        <p
          className={`stop-result notice ${result.ok ? 'notice-good' : 'notice-error'}`}
          role={result.ok ? 'status' : 'alert'}
        >
          {result.text}
          <button type="button" onClick={() => setResult(null)}>
            Dismiss
          </button>
        </p>
      )}
    </>
  );
}
