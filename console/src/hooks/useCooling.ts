import { useEffect, useState } from 'react';
import type { DeviceSummary, RunCooling, ExposureStage, PlanStage } from '../api/types';

export function useCooling(camera: DeviceSummary, stage?: ExposureStage | PlanStage, policy?: RunCooling) {
  const until = stage?.stage === 'cooling' ? stage.until_ms : undefined;
  const [now, setNow] = useState(Date.now);
  useEffect(() => {
    if (!until) return;
    const tick = window.setInterval(() => setNow(Date.now()), 500);
    return () => window.clearInterval(tick);
  }, [until]);
  if (!until || !policy) return;
  const c = camera.state?.class === 'camera' && camera.connection.state === 'connected' ? camera.state : null;
  const time = Math.max(now, c?.temperature_at_ms ?? 0);
  const fresh = c?.temperature_at_ms && time - c.temperature_at_ms <= 15_000;
  const read = fresh && c.temperature_c != null ? c.temperature_c.toFixed(1) + '°' : 'Reading sensor';
  const remaining = Math.max(0, Math.ceil((until - time) / 1000));
  return 'Cooling · ' + read + ' → ' + policy.target_c + ' ± ' + policy.tolerance_c + ' °C · ' + remaining + ' s left';
}
