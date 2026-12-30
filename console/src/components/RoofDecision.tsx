import { useEffect, useState } from 'react';
import type { FollowCheck, RoofCheck } from '../api/types';

export default function RoofDecision({ check, cancel, submit, sending }: {
  check: RoofCheck | FollowCheck; cancel: () => void; submit: () => void; sending: boolean;
}) {
  const [now, setNow] = useState(Date.now);
  useEffect(() => {
    const tick = setInterval(() => setNow(Date.now()), 250);
    return () => clearInterval(tick);
  }, []);
  const seconds = Math.max(0, Math.ceil((check.expires_ms - now) / 1000));
  const follow = 'dome' in check;
  return (
    <section className="roof-check" aria-label={follow ? 'Confirm following' : 'Confirm roof'}>
      <strong>{follow ? 'Follow ' + check.mount : 'Open ' + check.roof}?</strong>
      <dl className="frame-facts">
        <div><dt>Shutter</dt><dd>{follow ? 'Open' : 'Closed'}</dd></div>
        <div><dt>Safe</dt><dd>{check.weather.join(', ')}</dd></div>
        {follow ? <div><dt>Dome</dt><dd>{check.dome}</dd></div>
          : <div><dt>Parked</dt><dd>{check.parked.join(', ')}</dd></div>}
      </dl>
      <p className="attention">{check.simulated && 'Simulator. '}
        {follow ? 'Check clearance. The dome may turn.' : 'Check the path. Stay with the roof.'}</p>
      <div className="row">
        <button type="button" disabled={sending} onClick={cancel}>{seconds ? 'Cancel' : 'Back'}</button>
        {seconds > 0 && <button type="button" className="caution" disabled={sending} onClick={submit}>
          {follow ? 'Confirm follow' : 'Confirm open'}
        </button>}
        <span className="muted">{seconds ? `${seconds} s` : 'Expired'}</span>
      </div>
    </section>
  );
}
