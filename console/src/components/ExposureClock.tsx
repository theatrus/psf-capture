import { useEffect, useState } from 'react';

/** Count from the daemon's timestamp, including after reconnects. A command
 * can still be reading or saving a frame once the shutter has closed. */
export default function ExposureClock({ start, seconds }: { start: number; seconds: number }) {
  const [now, setNow] = useState(Date.now);
  const left = Math.ceil((start + seconds * 1000 - now) / 1000);
  const finished = left <= 0;
  useEffect(() => {
    if (finished) return;
    const timer = window.setInterval(() => setNow(Date.now()), 250);
    return () => window.clearInterval(timer);
  }, [finished]);
  // A clock that's behind the rig cannot give a useful estimate.
  if (now < start) return null;
  const remaining = left < 60 ? `${left} s` : `${Math.floor(left / 60)}:${String(left % 60).padStart(2, '0')}`;
  return (
    <span className="exposure-clock" role="timer" aria-label="Exposure left">
      {finished ? 'Finishing' : `${remaining} left`}
    </span>
  );
}
