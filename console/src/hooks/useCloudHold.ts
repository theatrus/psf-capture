import { useEffect, useState } from 'react';
import type { CloudHold } from '../api/types';
import type { RunState } from '../runState';

export function useCloudHold(hold?: CloudHold): RunState | undefined {
  const [now, setNow] = useState(Date.now);
  const end = hold?.expires_at_ms;
  useEffect(() => {
    if (!end) return;
    const tick = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(tick);
  }, [end]);
  if (!hold || !end) return;
  const left = Math.max(0, Math.ceil((end - now) / 60000));
  const retry = new Date(hold.retry_at_ms).toLocaleTimeString([], {hour: '2-digit', minute: '2-digit'});
  const next = hold.trial ? (hold.trial === 1 ? 'Test 2' : 'Check stars')
    : hold.retry_at_ms >= end ? 'End run' : 'Retry ' + retry;
  return {
    now: hold.trial ? 'Cloud test · ' + hold.trial + '/2' : 'Cloud hold · ' + (hold.blocked ?? hold.reason),
    next: next + ' · ' + left + ' min left',
    tone: 'warning',
  };
}
