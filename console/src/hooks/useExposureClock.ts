import { useEffect, useState } from 'react';
import type { DeviceSummary } from '../api/types';

/** Use the daemon's command start for both clocks, including after a reconnect. */
export function useExposureClock(camera: DeviceSummary, live: boolean) {
  const { running, running_since_ms: start } = camera;
  const seconds = live && !camera.held_by && running?.command === 'expose' ? running.seconds : 0;
  const [now, setNow] = useState(Date.now);
  const end = start !== undefined && seconds >= 1 ? start + seconds * 1000 : null;
  const ticking = end !== null && now < end;
  useEffect(() => {
    if (!ticking) return;
    const timer = window.setInterval(() => setNow(Date.now()), 250);
    return () => window.clearInterval(timer);
  }, [ticking]);

  // A clock behind the rig cannot give a useful estimate.
  if (end === null || start === undefined || now < start) return null;
  const left = Math.ceil((end - now) / 1000);
  // Reading and saving can continue after the shutter closes.
  if (left <= 0) return { text: 'Finishing', elapsed: seconds };
  const remaining = left < 60 ? `${left} s` : `${Math.floor(left / 60)}:${String(left % 60).padStart(2, '0')}`;
  return { text: `${remaining} left`, elapsed: Math.max(0, seconds - left) };
}
