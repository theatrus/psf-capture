import { queueRunAction, removeRunAction } from '../api/client';
import type { DeviceSummary, ExposureRun, RunAction } from '../api/types';
import { words } from '../format';
import { useMayOperate, useRig } from '../hooks/useRig';
import { useSend } from '../hooks/useSend';
import { hasNextLight } from '../runState';

export default function RunActions({ camera, run }: { camera: DeviceSummary; run: ExposureRun }) {
  const { devices, link } = useRig();
  const mayOperate = useMayOperate();
  const { sending, error, send } = useSend();
  const { center_on, flip, guide } = run.request;
  const mount = devices.find(d => d.class === 'mount' && camera.looks_through.includes(d.id));
  const guideCamera = devices.find(d => d.class === 'camera' && d.id === guide?.settings.camera);
  const queued = run.action_next;
  const ready = mount?.connection.state === 'connected' && mount.state?.class === 'mount' && mount.state;
  const canGuide = ready && guideCamera?.connection.state === 'connected' && guideCamera.looks_through.includes(mount.id);
  const choices: RunAction[] = [];
  if (ready && center_on) choices.push('recenter');
  const dithers = canGuide || (ready && ready.can_guide && run.request.mount_dither);
  if (dithers && run.stage.stage !== 'dithering') choices.push('dither');
  if (ready && center_on && flip && ready.pier_side && ready.sidereal_zero_ms !== null && !ready.slewing) {
    choices.push('flip');
  }
  if (!queued && (!mayOperate || !hasNextLight(run, camera) || choices.length === 0)) return null;
  const disabled = sending || link !== 'live';
  return (
    <section className="run-focus controls" aria-label="Next light">
      {queued ? (
        <div className="row split">
          <strong>{words(queued)} queued</strong>
          {mayOperate && (
            <button type="button" disabled={disabled} onClick={() => void send(() => removeRunAction(camera.id))}>
              Remove {queued}
            </button>
          )}
        </div>
      ) : (
        <>
          <strong>Next light</strong>
          <div className="row focus-actions">
            {choices.map(action => (
              <button type="button" key={action} disabled={disabled}
                title={action === 'flip' ? 'Wait for the configured crossing' : undefined}
                onClick={() => void send(() => queueRunAction(camera.id, action))}>
                {words(action)}
              </button>
            ))}
          </div>
        </>
      )}
      {queued === 'flip' && <p className="muted">Wait for crossing</p>}
      {error && <p className="command-error" role="alert">{error}</p>}
    </section>
  );
}
