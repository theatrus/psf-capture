import { Save } from 'lucide-react';
import type { DeviceSummary } from '../api/types';
import { useCommand } from '../hooks/useCommand';
import { useMayOperate, useRig } from '../hooks/useRig';

export default function RetrySave({ camera, issued, active, reason }: {
  reason?: string | null;
  camera: DeviceSummary;
  issued: number;
  active: boolean;
}) {
  const { busy, checking, failure, send } = useCommand(camera);
  const { link } = useRig();
  const mayOperate = useMayOperate();
  const saving = camera.running?.command === 'retry_save';
  const error = failure?.text ?? reason;
  return (
    <div className="retry-save">
      <div className="row split">
        <div className="retry-copy">
          <strong role={failure ? 'alert' : undefined}>{failure ? 'Save failed' : 'Unsaved'}</strong>
          {!active && <span>New exposure replaces it.</span>}
        </div>
        {mayOperate && !active && (
          <button type="button" className="primary" disabled={busy || checking || link !== 'live'}
            onClick={() => void send({ command: 'retry_save', issued })}>
            <Save size={16} aria-hidden="true" /> {saving ? 'Saving…' : 'Retry save'}
          </button>
        )}
      </div>
      {error && <details><summary>Details</summary><p>{error}</p></details>}
    </div>
  );
}
