import { useEffect, useState } from 'react';
import type { Guiding, RunGuiding } from '../api/types';

/** Tick only while the guide star is missing. */
export function useGuideLoss(guiding: Guiding | null | undefined, guide?: RunGuiding | null) {
  const since = guiding?.stage.stage === 'star_lost' ? guiding.lost_since_ms : undefined;
  const [now, setNow] = useState(Date.now);
  useEffect(() => {
    if (since === undefined) return;
    const timer = window.setInterval(() => setNow(Date.now()), 250);
    return () => window.clearInterval(timer);
  }, [since]);
  if (since === undefined) return null;
  const elapsed = Math.max(0, (now - since) / 1000);
  const loss = guide?.loss;
  const remaining = Math.ceil((loss?.after_seconds ?? 30) - elapsed);
  const action = loss?.interrupt ? (remaining > 0 ? `Retry in ${remaining} s` : 'Retry light') : 'Finish light';
  return { now: `Star lost · ${Math.floor(elapsed)} s`, next: action, tone: 'warning' as const };
}
