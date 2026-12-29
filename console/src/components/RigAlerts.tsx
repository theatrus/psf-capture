import { useEffect, useState } from 'react';
import { getAlertStatus, sendTestAlert } from '../api/client';
import type { AlertStatus } from '../api/types';
import { useMayConfigure, useRig } from '../hooks/useRig';
import { useSend } from '../hooks/useSend';

function delivery(status: AlertStatus) {
  if (!status.enabled) return 'Off';
  if (status.testing) return 'Sending test…';
  if (status.pending) return status.pending + ' queued';
  if (status.test_ok != null) return status.test_ok ? 'Test sent' : 'Test failed';
  if (status.problem) return 'Delivery failed';
  if (status.last_sent_ms) return 'Last sent ' + new Date(status.last_sent_ms).toLocaleTimeString();
  return 'Ready';
}

export default function RigAlerts() {
  const { link, session } = useRig();
  const configure = useMayConfigure() && !session?.live;
  const [status, show] = useState<AlertStatus>();
  const [failed, unavailable] = useState(false);
  const { sending, error, send } = useSend();
  const online = link === 'live' && !!session?.role;
  useEffect(() => {
    if (!online || sending) return;
    let active = true;
    let timer: number | undefined;
    async function poll() {
      let next = 5000;
      try {
        const current = await getAlertStatus();
        if (!active) return;
        show(current);
        unavailable(false);
        if (current.testing || current.pending) next = 750;
      } catch {
        if (active) unavailable(true);
      }
      if (active) timer = window.setTimeout(poll, next);
    }
    void poll();
    return () => { active = false; window.clearTimeout(timer); };
  }, [online, sending]);
  const ready = !!status && online && !failed;
  const label = !online ? 'Offline' : failed ? 'Unavailable' : !status ? 'Checking…' : delivery(status);
  return (
    <div className="alert-options rig-alerts">
      <div>
        <h3>Rig alerts</h3>
        <p role="status" className="muted">{label}
          {ready && !status.enabled && !status.problem && configure && ' · Set up alerts.json'}
        </p>
        {ready && status.problem && <p className="attention">{status.problem}</p>}
        {ready && !!(status.sent || status.failed || status.dropped) &&
          <p className="muted">{status.sent} sent · {status.failed} failed · {status.dropped} dropped</p>}
        {error && <p role="alert">{error}</p>}
      </div>
      {configure && status?.enabled && (
        <button type="button" disabled={!ready || sending || status.testing || status.test_after_ms !== null}
          onClick={() => void send(async () => show(await sendTestAlert()))}>Send test</button>
      )}
    </div>
  );
}
