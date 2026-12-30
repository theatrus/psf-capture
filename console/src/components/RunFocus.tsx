import { Focus, ListPlus } from 'lucide-react';
import { Link } from 'react-router-dom';
import { cancelAutofocus, queueAutofocus, queuePlanFocus, removePlanFocus, removeQueuedAutofocus, startAutofocus } from '../api/client';
import type { DeviceSummary, ExposureRun, PlanRun } from '../api/types';
import { focusEnded, focusStage } from '../format';
import { useFocusSettings } from '../hooks/useFocusSettings';
import { useMayOperate, useRig } from '../hooks/useRig';
import { useSend } from '../hooks/useSend';
import { pathBlocked } from '../reservations';
import { hasNextLight } from '../runState';
import FocusChart from './FocusChart';
import FocusFields from './FocusFields';

/** A one-off sweep on the current filter, or on the next light's filter. */
export default function RunFocus({ camera, run, plan, busy }: {
  camera: DeviceSummary;
  run?: ExposureRun;
  plan?: PlanRun;
  busy: boolean;
}) {
  const { autofocus, devices, link, session, recovery } = useRig();
  const mayOperate = useMayOperate();
  const work = plan ?? run;
  const queued = work?.focus_next;
  const settings = useFocusSettings(camera.id, queued);
  const { request, problem } = settings;
  const { error, send, sending } = useSend();
  const linked = devices.some((d) => d.class === 'focuser' && camera.looks_through.includes(d.id));
  const focus = autofocus?.request.camera === camera.id ? autofocus : null;
  const sweeping = focus && !focusEnded(focus.stage);
  const now = linked && (!work || work.stage.stage === 'paused');
  const next = linked && (plan ? !['finishing', 'stopping'].includes(plan.stage.stage) : run && hasNextLight(run, camera));
  const result = focus && work && focus.started_at_ms >= work.started_at_ms && focusStage(focus.stage);
  if (!sweeping && !queued && !result && !(mayOperate && (now || next))) return null;
  return (
    <section className="run-focus controls" aria-label="Autofocus">
      {sweeping ? (
        <>
          <div className="row split">
            <Link className="tool-link" to="/focus"><Focus size={16} />{focus.backlash ? 'Backlash' : 'Autofocus'}</Link>
            {mayOperate && (
              <button type="button" disabled={sending || focus.stage.stage === 'returning'}
                title="Cancel and restore focus" onClick={() => void send(cancelAutofocus)}>
                {focus.backlash ? 'Cancel test' : 'Cancel AF'}
              </button>
            )}
          </div>
          {focus.points.length > 0 && <FocusChart run={focus} />}
        </>
      ) : (
        <>
          {queued && (
            <div className="row split">
              <div>
                <strong>AF queued</strong>
                <p className="muted">Next light · {queued.seconds} s · step {queued.step}</p>
              </div>
              {mayOperate && (
                <button type="button" disabled={sending} onClick={() => void send(() => plan ? removePlanFocus() : removeQueuedAutofocus(camera.id))}>
                  Remove AF
                </button>
              )}
            </div>
          )}
          {mayOperate && (now || (next && !queued)) && (
            <>
              <div className="row focus-actions">
                {now && (
                  <button type="button" disabled={recovery?.phase === 'checking' || busy || sending || pathBlocked(devices, camera.id, session) || !!problem}
                    title="Autofocus on the current filter" onClick={() => void send(() => startAutofocus(request))}>
                    <Focus size={16} /> Focus now
                  </button>
                )}
                {next && !queued && (
                  <button type="button" disabled={link !== 'live' || sending || !!problem}
                    title="Autofocus before the next light" onClick={() => void send(() => plan ? queuePlanFocus(request) : queueAutofocus(request))}>
                    <ListPlus size={16} /> Focus next
                  </button>
                )}
              </div>
              <details>
                <summary>AF settings <span className="muted">{problem ?? `${request.seconds} s · step ${request.step}`}</span></summary>
                <div className="controls"><FocusFields settings={settings} compact /></div>
              </details>
            </>
          )}
          {result && <Link to="/focus" className={result.tone === 'error' ? 'command-error' : 'focus-result'}>{result.text}</Link>}
        </>
      )}
      {error && <p className="command-error" role="alert">{error}</p>}
    </section>
  );
}
