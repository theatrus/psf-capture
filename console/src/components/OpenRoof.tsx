import { useEffect, useState } from 'react';
import { checkRoof, openRoof } from '../api/client';
import type { RigState } from '../api/rig';
import type { RoofCheck, SafetySourceState } from '../api/types';
import { runEnded } from '../format';
import { useRig } from '../hooks/useRig';
import { useSend } from '../hooks/useSend';
import { planEnded } from '../plan';

function blocker(rig: RigState, source: SafetySourceState): string | undefined {
  if (rig.link !== 'live' || !rig.safety) return 'Reconnect';
  if (rig.safety.acting) return 'Wait for safety';
  const plan = rig.director?.run;
  if (plan && !planEnded(plan.stage) && plan.stage.stage !== 'paused') return 'Pause plan';
  if (rig.exposureRuns.some(r => !runEnded(r.stage) && r.stage.stage !== 'paused')) return 'Pause run';
  if (rig.routines?.active.length) return 'Finish routine';
  const enabled = rig.safety.sources.filter(s => s.enabled);
  if (enabled.some(s => s.drill || s.overridden_until_ms != null)) return 'End drill or override';
  if (!enabled.some(s => s.kind === 'monitor')) return 'Connect a safety monitor';
  const problem = enabled.find(s => s.failed_checks || (s.kind === 'roof'
    ? !['closed', 'open'].includes(s.reading?.roof ?? '') || !['safe', 'unsafe'].includes(s.phase)
    : s.phase !== 'safe' || !s.permits));
  if (problem) return `Check ${problem.name}`;
  if (source.reading?.roof !== 'closed') return 'Check shutter';
  const mounts = rig.devices.filter(d => d.class === 'mount');
  if (!mounts.length || mounts.some(d => d.connection.state !== 'connected')) return 'Connect mount';
  if (mounts.some(d => d.state?.class !== 'mount' || !d.state.parked
    || d.state.tracking || d.state.slewing || d.state.position_state === 'unknown')) return 'Verify park';
  const busy = rig.devices.find(d => d.reservation || d.running || d.held_by);
  if (busy) return `Release ${busy.name}`;
}

function Decision({ check, cancel, submit, sending }: {
  check: RoofCheck; cancel: () => void; submit: () => void; sending: boolean;
}) {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    const tick = setInterval(() => setNow(Date.now()), 250);
    return () => clearInterval(tick);
  }, []);
  const seconds = Math.max(0, Math.ceil((check.expires_ms - now) / 1000));
  return (
    <section className="roof-check" aria-label="Confirm roof">
      <strong>Open {check.roof}?</strong>
      <dl className="frame-facts">
        <div><dt>Shutter</dt><dd>Closed</dd></div>
        <div><dt>Safe</dt><dd>{check.weather.join(', ')}</dd></div>
        <div><dt>Parked</dt><dd>{check.parked.join(', ')}</dd></div>
      </dl>
      <p className="attention">{check.simulated ? 'Simulator. ' : ''}Check the path. Stay with the roof.</p>
      <div className="row">
        <button type="button" disabled={sending} onClick={cancel}>{seconds ? 'Cancel' : 'Back'}</button>
        {seconds > 0 && <button type="button" className="caution" disabled={sending} onClick={submit}>Confirm open</button>}
        <span className="muted">{seconds ? `${seconds} s` : 'Expired'}</span>
      </div>
    </section>
  );
}

function Request({ roof }: { roof: string }) {
  const [check, setCheck] = useState<RoofCheck | null>(null);
  const { sending, error, send } = useSend();
  const cancel = () => setCheck(null);
  return (
    <div className="roof-request">
      {check
        ? <Decision check={check} sending={sending} cancel={cancel}
            submit={() => void send(async () => {
              try { await openRoof(check); } finally { cancel(); }
            })} />
        : <button type="button" disabled={sending}
            onClick={() => void send(async () => setCheck(await checkRoof(roof)))}>Open roof</button>}
      {error && <p className="command-error" role="alert">{error}</p>}
    </div>
  );
}

export default function OpenRoof({ source }: { source: SafetySourceState }) {
  const rig = useRig();
  if (rig.safety?.step === 'opening' || source.reading?.roof === 'open') return null;
  // Discard a pending decision when conditions change or the session drops.
  const wait = blocker(rig, source);
  return wait ? (
    <div className="row">
      <button type="button" disabled>Open roof</button>
      <span className="muted">{wait}</span>
    </div>
  ) : <Request key={rig.run} roof={source.name} />;
}
