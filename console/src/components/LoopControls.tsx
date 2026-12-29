import { Square } from 'lucide-react';
import type { CameraLoop, DeviceSummary } from '../api/types';
import { endLoop } from '../api/client';
import { useSend } from '../hooks/useSend';
import AbortControl from './AbortControl';

export default function LoopControls({ camera, preview }: { camera: DeviceSummary; preview: CameraLoop }) {
  const { error, sending, send } = useSend();
  const ending = preview.stage.stage === 'finishing';
  return (
    <div className="controls run-actions">
      <div className="row">
        <button type="button" disabled={sending || ending} title="Finish the current preview"
          onClick={() => void send(() => endLoop(camera.id))}>
          <Square size={15} aria-hidden="true" /> {ending ? 'Ending…' : 'End loop'}
        </button>
        <AbortControl device={camera} />
      </div>
      {error && <p className="command-error" role="alert">{error}</p>}
    </div>
  );
}
