import type { DeviceSummary } from '../api/types';
import { useCommand } from '../hooks/useCommand';
import CommandError from './CommandError';

/** Whether an abort would end something. A filter wheel cannot stop
 *  between two slots. */
function stoppable({ running, state }: DeviceSummary): boolean {
  switch (state?.class) {
    case 'mount':
      return running !== null || state.slewing;
    case 'focuser':
      return running !== null || state.moving;
    case 'camera':
      return running !== null;
    default:
      return false;
  }
}

/** Ends what one device is doing. Shown while there is something to end. */
export default function AbortControl({ device }: { device: DeviceSummary }) {
  const { failure, send } = useCommand(device);
  return (
    <>
      {stoppable(device) && (
        <button type="button" className="abort-button" onClick={() => void send({ command: 'abort' })}>
          Abort
        </button>
      )}
      <CommandError failure={failure} />
    </>
  );
}
