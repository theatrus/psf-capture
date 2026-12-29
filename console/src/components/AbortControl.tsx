import type { DeviceSummary } from '../api/types';
import { useCommand } from '../hooks/useCommand';
import CommandError from './CommandError';
import { findingHome } from '../home';

/** Whether an abort would end something. A filter wheel cannot stop
 *  between two slots. */
function stoppable({ running, held_by, state }: DeviceSummary): boolean {
  const used = running !== null || held_by !== null;
  switch (state?.class) {
    case 'mount':
      return state.controls?.abort !== false && (used || state.slewing);
    case 'rotator':
      return running !== null || state.moving;
    case 'focuser':
      return state.can_abort !== false && (used || state.moving);
    case 'camera':
      return used && state.can_abort !== false;
    default:
      return false;
  }
}

/** Ends what one device is doing, and the operation that has it. Shown
 *  while there is something to end. */
export default function AbortControl({ device }: { device: DeviceSummary }) {
  const { failure, send } = useCommand(device);
  return (
    <>
      {stoppable(device) && (
        <button type="button" className="abort-button" title={`Abort ${device.name} now`} onClick={() => void send({ command: 'abort' })}>
          {findingHome(device) ? 'Stop home' : 'Abort'}
        </button>
      )}
      <CommandError failure={failure} />
    </>
  );
}
