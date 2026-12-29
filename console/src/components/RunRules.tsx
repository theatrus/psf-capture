import { useEffect, useState } from 'react';
import { pausePolicy, releasePolicy } from '../api/client';
import type { DirectorSettings, ExposureRequest, ExposureRun, PlanRun, PolicyHold, RunPolicy } from '../api/types';
import { actorName, duration, ruleNames } from '../format';
import { useMayOperate, useRig } from '../hooks/useRig';
import { useSend } from '../hooks/useSend';

function Remaining({ hold }: { hold: PolicyHold }) {
  const [now, setNow] = useState(Date.now);
  useEffect(() => {
    const tick = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(tick);
  }, []);
  const left = Math.ceil((hold.until_ms - Math.max(hold.since_ms, now)) / 1000);
  return <span title={new Date(hold.until_ms).toLocaleTimeString()}>{left > 0 ? duration(left) + ' left' : 'Checking…'}</span>;
}

export default function RunRules({ camera, run, settings }: {
  camera: string;
  run: ExposureRun | PlanRun;
  settings: ExposureRequest | DirectorSettings;
}) {
  const { triggers, link } = useRig();
  const mayOperate = useMayOperate();
  const { error, sending, send } = useSend();
  const [choice, choose] = useState<RunPolicy>();
  const [minutes, setMinutes] = useState('15');
  const [reason, setReason] = useState('');
  const focus = triggers.find(t => t.request.camera === camera);
  const list: RunPolicy[] = [];
  if (focus?.filter) list.push('filter');
  if (focus?.degrees != null) list.push('temperature');
  if (focus?.minutes != null) list.push('elapsed');
  if (focus?.hfr_percent != null) list.push('hfr');
  if (list.length) list.unshift('autofocus');
  if (settings.guide?.dither || settings.mount_dither) list.push('dither');
  if (!('steps' in settings) || settings.center_on) list.push('drift');
  const holds = run.policy_holds ?? [];
  const available = list.filter(p => !holds.some(h => h.policy === p));
  const policy = choice && available.includes(choice) ? choice : available[0];
  const scope = { camera, plan: !('request' in run), started_at_ms: run.started_at_ms };
  if (['finishing', 'stopping', 'ending'].includes(run.stage.stage) ||
      ('steps' in settings && !settings.steps.some(s => s.image_type === 'light'))) return null;
  if (!holds.length && (!policy || !mayOperate)) return null;
  const disabled = sending || link !== 'live';
  const seconds = Math.round(Number(minutes) * 60);
  const valid = Number.isInteger(Number(minutes) * 10) && seconds >= 6 && seconds <= 43200;
  return (
    <section className="run-rules controls" aria-label="Run rules">
      {holds.map(hold => (
        <div key={hold.id} className="paused-rule">
          <div>
            <strong>{ruleNames[hold.policy]} paused</strong>
            <p><Remaining hold={hold} /> · {actorName(hold.actor)}</p>
            {hold.reason && <p>{hold.reason}</p>}
          </div>
          {mayOperate && <button type="button" disabled={disabled}
            aria-label={`Resume ${ruleNames[hold.policy]}`}
            onClick={() => void send(() => releasePolicy({ run: scope, id: hold.id }))}>Resume</button>}
        </div>
      ))}
      {mayOperate && policy && (
        <details>
          <summary>Pause rules</summary>
          <form className="controls" onSubmit={e => {
            e.preventDefault();
            if (valid && !disabled) void send(async () => {
              await pausePolicy({ run: scope, policy, seconds, ...(reason.trim() && { reason: reason.trim() }) });
              setReason('');
            });
          }}>
            <div className="row equal-fields">
              <label>Rule
                <select value={policy} onChange={e => choose(e.target.value as RunPolicy)}>
                  {available.map(p => <option key={p} value={p}>{ruleNames[p]}</option>)}
                </select>
              </label>
              <label>Minutes
                <input type="number" min="0.1" max="720" step="0.1" inputMode="decimal" value={minutes}
                  onChange={e => setMinutes(e.target.value)} />
              </label>
            </div>
            <label>Reason
              <input maxLength={120} placeholder="Optional" value={reason} onChange={e => setReason(e.target.value)} />
            </label>
            <button type="submit" disabled={disabled || !valid}>Pause rule</button>
          </form>
        </details>
      )}
      {error && <p className="command-error" role="alert">{error}</p>}
    </section>
  );
}
