import { useCallback, useState } from 'react';
import { useRig } from './useRig';
import { blocked } from '../reservations';
import { ApiError, sendCommand } from '../api/client';
import type { DeviceCommand, DeviceSummary } from '../api/types';

export interface CommandFailure {
  text: string;
  /** An abort ended it, which someone wanted. */
  aborted: boolean;
}

/**
 * Sends a device its commands and keeps the last failure. `busy` while one
 * of them runs, while the device runs one from anywhere else, since another
 * would only wait behind it, and while an operation has it to itself.
 */
export function useCommand({ id, running, held_by, reservation }: Pick<DeviceSummary, 'id' | 'running' | 'held_by' | 'reservation'>) {
  const { session, recovery } = useRig();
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

  return { checking: recovery?.phase === 'checking', busy: sending || running !== null || held_by !== null || blocked(session, reservation), failure, send };
}
