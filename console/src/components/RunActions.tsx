import { queuePlanAction, queueRunAction, removePlanAction, removeRunAction } from '../api/client';
import type { DeviceSummary, DirectorSettings, ExposureRun, PlanAction, PlanRun, RunAction } from '../api/types';
import { words } from '../format';
import { useMayOperate, useRig } from '../hooks/useRig';
import { useSend } from '../hooks/useSend';
import { hasNextLight } from '../runState';

export default function RunActions({ camera, run }: { camera: DeviceSummary; run: ExposureRun }) {
  const { devices } = useRig();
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
  if (!queued && !hasNextLight(run, camera)) return null;
  return <Actions choices={choices} queued={queued} enqueue={action => queueRunAction(camera.id, action)}
    remove={() => removeRunAction(camera.id)} />;
}

export function PlanActions({ camera, run, settings }: {
  camera: DeviceSummary;
  run: PlanRun;
  settings: DirectorSettings;
}) {
  const { devices } = useRig();
  const { stage, target } = run;
  if (stage.stage === 'stopping' || stage.stage === 'finishing') return null;
  const mount = devices.find(d => d.class === 'mount' && camera.looks_through.includes(d.id));
  const ready = mount?.connection.state === 'connected' && mount.state?.class === 'mount' && mount.state;
  const step = stage.stage === 'working' ? stage.step : undefined;
  const choices: PlanAction[] = [];
  if (ready && step !== 'centering') choices.push('recenter');
  if (ready && ready.can_guide && (settings.mount_dither || settings.guide) && step !== 'dithering') choices.push('dither');
  if (target && settings.flip && ready && ready.pier_side && ready.sidereal_zero_ms !== null &&
    ready.tracking && !ready.slewing && !ready.parked) choices.push('flip');
  if (target) choices.push('skip_target');
  return <Actions choices={choices} queued={run.action_next?.action} target={target?.name}
    enqueue={action => queuePlanAction({
      action, ...((action === 'skip_target' || action === 'flip') && { target_id: target?.id }),
    })}
    remove={removePlanAction} />;
}

function Actions<A extends PlanAction>({ choices, queued, enqueue, remove, target }: {
  choices: A[];
  queued?: A;
  target?: string;
  enqueue: (action: A) => Promise<unknown>;
  remove: () => Promise<unknown>;
}) {
  const { link } = useRig();
  const mayOperate = useMayOperate();
  const { sending, error, send } = useSend();
  if (!queued && (!mayOperate || choices.length === 0)) return null;
  const disabled = sending || link !== 'live';
  return (
    <section className="run-focus controls" aria-label="Next light">
      {queued ? (
        <div className="row split">
          <strong>{words(queued)} queued</strong>
          {mayOperate && (
            <button type="button" disabled={disabled} onClick={() => void send(remove)}>
              {queued === 'skip_target' ? 'Cancel skip' : `Remove ${queued}`}
            </button>
          )}
        </div>
      ) : (
        <>
          <strong>Next light{target && <span className="muted"> · {target}</span>}</strong>
          <div className="row focus-actions">
            {choices.map(action => (
              <button type="button" key={action} disabled={disabled}
                title={action === 'flip' ? 'Wait for the configured crossing' : action === 'skip_target' ? `Skip ${target} once` : undefined}
                onClick={() => void send(() => enqueue(action))}>
                {words(action)}
              </button>
            ))}
          </div>
        </>
      )}
      {queued === 'skip_target' && <p className="muted">Skip {target} once</p>}
      {queued === 'flip' && <p className="muted">Wait for crossing</p>}
      {error && <p className="command-error" role="alert">{error}</p>}
    </section>
  );
}
