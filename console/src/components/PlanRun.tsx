import { useState } from 'react';
import { Link } from 'react-router-dom';
import { reserved } from '../reservations';
import { startPlan } from '../api/client';
import type { DirectorState } from '../api/types';
import { isTimed } from '../flip';
import { duration } from '../format';
import { useMayOperate, useRecoveryHold, useRig } from '../hooks/useRig';
import { useSend } from '../hooks/useSend';
import PlanControls from './PlanControls';
import { planEnded, plannedCamera, planStage, uploadsText, NO_FLIP } from '../plan';

export function Trouble({ error }: { error: string | null }) {
  return error ? (
    <p className="command-error" role="alert">
      {error}
    </p>
  ) : null;
}

/** The plan being carried out, or how that ended. */
export function RunPart({ director, toolbar = false }: { director: DirectorState; toolbar?: boolean }) {
  const recovering = useRecoveryHold();
  const { devices, safety, automationHold } = useRig();
  const timed = devices.some(isTimed);
  const taken = reserved(devices, director.camera, director.settings.guide?.settings.camera);
  const mayOperate = useMayOperate();
  const [attended, setAttended] = useState(false);
  const unwatched = safety?.verdict.is === 'unwatched';
  const { sending, error, send } = useSend();
  const { run, plan, uploads, settings } = director;
  const runs = run !== null && !planEnded(run.stage);
  const stage = run && planStage(run.stage);
  const frames = uploadsText(uploads);
  const blocked = plan?.goals.find(g => g.problem);
  return (
    <section className="panel controls plan-status" aria-label="Plan status">
      {stage && (
        <p className={`notice ${stage.tone ? `notice-${stage.tone}` : 'focus-stage'}`} role="status">
          {stage.text}
        </p>
      )}
      {run && (
        <dl className="frame-facts">
          {run.frame && (
            <div>
              <dt>Frame</dt>
              <dd>
                {run.frame.target}, {run.frame.filter}, {duration(run.frame.seconds)}
              </dd>
            </div>
          )}
          {run.choice && (
            <div>
              <dt>Why</dt>
              <dd>{run.choice}</dd>
            </div>
          )}
          {run.frame?.settings && (
            <div>
              <dt>Camera</dt>
              <dd>{plannedCamera(run.frame.settings, run.frame.angle_degrees)}</dd>
            </div>
          )}
          <div>
            <dt>Taken</dt>
            <dd>
              {run.taken} since {new Date(run.started_at_ms).toLocaleString()}
            </dd>
          </div>
        </dl>
      )}
      {frames && (
        <p className={uploads.problem ? 'attention' : 'muted'}>
          Uploads · {frames}{uploads.limit_kib_s && ` · ${uploads.limit_kib_s} KiB/s max`}.{uploads.problem && ` ${uploads.problem.replace(/\.$/, '')}.`}
        </p>
      )}
      {mayOperate && !toolbar && (runs || plan) && (
        <>
          {!runs && unwatched && (
            <>
              <p className="attention">
                No weather or roof monitoring. <Link to="/safety">Set up safety</Link> or stay with the rig.
              </p>
              <label className="check">
                <input type="checkbox" checked={attended} onChange={(e) => setAttended(e.target.checked)} />
                I’ll monitor the rig tonight
              </label>
            </>
          )}
          <div className="row">
            {runs ? (
              <PlanControls run={run} />
            ) : (
              <button
                type="button"
                className="primary"
                disabled={sending || recovering || taken || !!automationHold || !!blocked || (unwatched && !attended)}
                onClick={() =>
                  void send(async () => {
                    await startPlan({ attended: unwatched && attended });
                    // which is for one night
                    setAttended(false);
                  })
                }
              >
                Start plan
              </button>
            )}
          </div>
          <p className="muted">
            {runs
              ? 'Stop plan leaves the mount in place.'
              : `Dusk to dawn${settings.park ? ' · Park at dawn' : ''}${unwatched ? '' : ' · Pauses if unsafe'}`}
          </p>
          {!runs && blocked && <p className="attention">{blocked.target} · {blocked.filter} · {blocked.problem}</p>}
          {!runs && timed && !settings.flip && <p className="attention">{NO_FLIP} Enable in Settings.</p>}
        </>
      )}
      <Trouble error={error} />
    </section>
  );
}
