import { useState } from 'react';
import { pausePolicy, releasePolicy } from '../api/client';
import type { DirectorSettings, ExposureRequest, ExposureRun, PlanRun, RunPolicy } from '../api/types';
import { actorName, ruleNames } from '../format';
import { useMayOperate, useRig } from '../hooks/useRig';
import { useSend } from '../hooks/useSend';
import { Remaining, TimedControl } from './TimedControl';

export default function RunRules({ camera, run, settings }: {
  camera: string;
  run: ExposureRun | PlanRun;
  settings: ExposureRequest | DirectorSettings;
}) {
  const { triggers, link } = useRig();
  const mayOperate = useMayOperate();
  const { error, sending, send } = useSend();
  const [choice, choose] = useState<RunPolicy>();
  const focus = triggers.find(t => t.request.camera === camera);
  const list: RunPolicy[] = [];
  if (focus?.filter) list.push('filter');
  if (focus?.degrees != null || focus?.thermal) list.push('temperature');
  if (focus?.minutes != null) list.push('elapsed');
  if (focus?.hfr_percent != null || focus?.hfr_limit_px != null) list.push('hfr');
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
          <TimedControl action="Pause rule" disabled={disabled}
            onSend={timing => pausePolicy({ run: scope, policy, ...timing })}>
            <label>Rule
              <select value={policy} onChange={e => choose(e.target.value as RunPolicy)}>
                {available.map(p => <option key={p} value={p}>{ruleNames[p]}</option>)}
              </select>
            </label>
          </TimedControl>
        </details>
      )}
      {error && <p className="command-error" role="alert">{error}</p>}
    </section>
  );
}
