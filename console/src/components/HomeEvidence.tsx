import { useEffect, useState } from 'react';
import type { DeviceSummary } from '../api/types';
import { duration, positionIssue, words } from '../format';
import { findingHome, homeBlocked } from '../home';
import { when } from '../recoveryTime';

function Time({ start }: { start?: number }) {
  const [now, setNow] = useState(Date.now);
  useEffect(() => {
    const timer = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(timer);
  }, []);
  return start && start <= now ? <> · {duration(Math.floor((now - start) / 1000))}</> : null;
}

export default function HomeEvidence({ device }: { device: DeviceSummary }) {
  const { home, state } = device;
  if (findingHome(device)) {
    const checking = state?.class === 'mount' && state.at_home && !state.slewing && !state.tracking;
    return <p className="notice focus-stage" role="status">
      {checking ? 'Checking home' : 'Finding home'}<Time start={device.running_since_ms} />
    </p>;
  }
  if (device.position_check) {
    const { at_ms, reason, readings } = device.position_check;
    const next = device.connection.state !== 'connected' ? 'Reconnect mount'
      : state?.class === 'mount' && state.slewing ? 'Stop motion'
      : state?.class === 'mount' && state.tracking ? 'Stop tracking'
      : readings < 3 ? `Checking · ${readings}/3` : 'Steady · 3/3';
    return <p className="notice notice-error" role="alert">
      {positionIssue[reason]} · {when(at_ms)}
      <br />{next}
    </p>;
  }
  if (!home) return null;
  if (homeBlocked(device) || !home.finished_at_ms || !home.position) {
    return <p className="notice notice-error" role="alert">
      {home.reason ?? 'Home interrupted. Verify position.'}
    </p>;
  }
  const at = new Date(home.finished_at_ms);
  return <p className="muted" role="status">
    Last home · {words(home.position)} · {duration((home.finished_at_ms - home.started_at_ms) / 1000)}
    {' · '}<time dateTime={at.toISOString()}>{at.toLocaleString([], { month: 'short', day: 'numeric', hour: '2-digit', minute: '2-digit' })}</time>
  </p>;
}
