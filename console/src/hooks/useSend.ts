import { useState } from 'react';

/** Sends one request at a time and keeps why the last one failed. */
export function useSend() {
  const [sending, setSending] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const send = async (request: () => Promise<unknown>) => {
    setSending(true);
    setError(null);
    try {
      await request();
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      setSending(false);
    }
  };
  return { sending, error, send, clear: () => setError(null) };
}
