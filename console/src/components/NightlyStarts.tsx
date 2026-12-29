import { CalendarClock } from 'lucide-react';
import { useState } from 'react';
import { Link } from 'react-router-dom';
import { scheduleNights } from '../api/client';
import type { DirectorState, NightlyAction } from '../api/types';
import { useMayConfigure, useMayOperate, useRig } from '../hooks/useRig';
import { useSend } from '../hooks/useSend';

import { nextNight, nightTime } from '../plan';

export default function NightlyStarts({ director, compact = false }: { director: DirectorState; compact?: boolean }) {
  const { link, safety } = useRig();
  const configure = useMayConfigure();
  const operate = useMayOperate();
  const op = useSend();
  const [confirm, review] = useState<NightlyAction>();
  const n = director.nightly;
  if (!n && (compact || !configure)) return null;
  const monitored = safety?.sources.some(source => source.enabled);
  const ready = monitored && director.settings.park;
  const start = n ? 'resume' : 'enable';
  const send = (action: NightlyAction) => void op.send(async () => {
    await scheduleNights({ action, id: n?.id });
    review(undefined);
  });
  const pending = op.sending || link !== 'live';
  return (
    <section className={`controls nights${compact ? ' nights-compact' : ' panel'}`} aria-label="Nightly starts">
      <div className="night-summary">
        <CalendarClock size={18} aria-hidden="true" />
        <div>
          <span>{n && !n.suspended ? 'Next start' : 'Nightly starts'}</span>
          <strong>{n ? nextNight(n) : 'Off'}</strong>
        </div>
        {n?.dawn_ms && <div><span>Dawn</span><strong>{nightTime.format(n.dawn_ms)}</strong></div>}
        {!confirm && !n && <button type="button" disabled={pending} onClick={() => review('enable')}>Schedule</button>}
        {!confirm && n && operate && (
          <div className="night-options">
            {!n.suspended && <button type="button" disabled={pending} onClick={() => send('suspend')}>Suspend</button>}
            {n.suspended && configure && (
              <button type="button" disabled={pending} onClick={() => review('resume')}>Resume nightly</button>
            )}
            <button type="button" disabled={pending} onClick={() => review('cancel')}>Cancel schedule</button>
          </div>
        )}
      </div>
      {n?.reason && <p className="attention">{n.reason}</p>}
      {confirm && (
        <div className="setup-confirm">
          {confirm === 'cancel' ? (
            <p>Cancel future starts?</p>
          ) : (
            <>
              <p>Start at each dusk? The mount can move unattended.</p>
              {!monitored && <Link className="tool-link" to="/safety">Enable monitoring</Link>}
              {!director.settings.park && <p className="attention">Enable Park at dawn in Plan settings.</p>}
            </>
          )}
          <div className="row">
            {confirm === 'cancel'
              ? <button type="button" className="abort-button" disabled={pending} onClick={() => send('cancel')}>Remove schedule</button>
              : <button type="button" className="primary" disabled={pending || !ready || !configure} onClick={() => send(start)}>Enable nightly</button>}
            <button type="button" disabled={op.sending} onClick={() => { review(undefined); op.clear(); }}>Back</button>
          </div>
        </div>
      )}
      {op.error && <p className="command-error" role="alert">{op.error}</p>}
    </section>
  );
}
