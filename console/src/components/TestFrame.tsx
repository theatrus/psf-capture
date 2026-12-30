import { Camera } from 'lucide-react';
import type { DeviceSummary } from '../api/types';
import { useCommand } from '../hooks/useCommand';
import { panelBlock } from '../rig';
import { useRig } from '../hooks/useRig';
import AbortControl from './AbortControl';
import CommandError from './CommandError';

/** Check framing without changing a draft, switching filters or saving a file. */
export default function TestFrame({ camera, blocked, onPanel }: { camera: DeviceSummary; blocked: boolean; onPanel: () => void }) {
  const { devices } = useRig();
  const { busy, checking, failure, send } = useCommand(camera);
  const wheel = devices.find((d) => d.class === 'filter_wheel' && camera.looks_through.includes(d.id))?.state;
  const filter = wheel?.class === 'filter_wheel' && wheel.current !== null ? wheel.slots[wheel.current] : null;
  const interlock = panelBlock(devices, camera.id);
  const exposing = camera.running?.command === 'expose';
  return (
    <div className="quick-frame controls">
      <div className="row">
        {exposing || camera.held_by ? (
          <AbortControl device={camera} />
        ) : (
          <>
            {filter && <span className="muted">Filter {filter}</span>}
            {interlock ? <button type="button" onClick={onPanel}>Panel controls</button> : <button type="button" disabled={blocked || busy || checking}
              aria-label="Test frame" aria-description="2 s light on the current filter. Not saved."
              title="2 s preview only"
              onClick={() => void send({ command: 'expose', seconds: 2, image_type: 'light', save: false })}>
              <Camera size={16} aria-hidden="true" /> Test frame · 2 s
            </button>}
          </>
        )}
      </div>
      <CommandError failure={failure} />
    </div>
  );
}
