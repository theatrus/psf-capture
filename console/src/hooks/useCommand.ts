import { useCallback, useState } from 'react';
import { sendCommand } from '../api/client';
import type { DeviceCommand, DeviceId } from '../api/types';

/** Sends a device its commands, one at a time, and keeps the last error. */
export function useCommand(id: DeviceId) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const send = useCallback(
    async (command: DeviceCommand) => {
      setBusy(true);
      setError(null);
      try {
        await sendCommand(id, command);
      } catch (e) {
        setError(e instanceof Error ? e.message : String(e));
      } finally {
        setBusy(false);
      }
    },
    [id],
  );

  return { busy, error, send };
}
