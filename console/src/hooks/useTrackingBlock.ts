import type { DeviceSummary } from '../api/types';
import { guideEnded, runEnded } from '../format';
import { planEnded } from '../plan';
import { flipBusy, flipHeld } from '../flip';
import { useRig } from './useRig';

/** Shared prerequisites for attended slews from Mount. */
export function useTrackingBlock(camera: DeviceSummary) {
  const { devices, exposureRuns, guiding, director, safety, link } = useRig();
  const mount = devices.find((d) => d.class === 'mount' && camera.looks_through.includes(d.id));
  const state = mount?.state?.class === 'mount' ? mount.state : null;
  const managed = director?.run?.stage;
  const busy = exposureRuns.some((r) => !runEnded(r.stage) && r.stage.stage !== 'paused')
    || (managed && !planEnded(managed) && managed.stage !== 'paused');
  const blocked = busy ? 'Pause run' : guiding && !guideEnded(guiding.stage) ? 'Stop guiding'
    : flipBusy(safety?.rehearsal) || flipHeld(safety?.rehearsal) ? 'Check flip'
    : camera.connection.state !== 'connected' ? 'Connect camera'
    : !state || mount?.connection.state !== 'connected' ? 'Connect mount'
    : state.position_state === 'unknown' ? 'Verify position'
    : state.parked ? 'Unpark first' : state.slewing ? 'Wait for slew'
    : !state.tracking ? 'Start tracking' : null;
  return link !== 'live' ? 'Reconnect' : blocked ?? camera.held_by ?? mount?.held_by ?? null;
}
