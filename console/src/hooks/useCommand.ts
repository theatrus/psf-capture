import { useCallback, useState } from 'react';
import { ApiError, sendCommand } from '../api/client';
import type { DeviceCommand, DeviceSummary } from '../api/types';

export interface CommandFailure {
  text: string;
  /** An abort ended it, which someone wanted. */
  aborted: boolean;
}

/**
 * Sends a device its commands and keeps the last failure. `busy` while one
 * of them runs, and while the device runs one from anywhere else, since
 * another would only wait behind it.
 */
export function useCommand({ id, running }: Pick<DeviceSummary, 'id' | 'running'>) {
  const [sending, setSending] = useState(false);
  const [failure, setFailure] = useState<CommandFailure | null>(null);

  const send = useCallback(
    async (command: DeviceCommand) => {
      setSending(true);
      setFailure(null);
      try {
        await sendCommand(id, command);
      } catch (e) {
        setFailure({
          text: e instanceof Error ? e.message : String(e),
          aborted: e instanceof ApiError && e.code === 'aborted',
        });
      } finally {
        setSending(false);
      }
    },
    [id],
  );

  return { busy: sending || running !== null, failure, send };
}
