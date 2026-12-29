import { runEnded } from './format';
import type { CameraLoop, DeviceSummary, ExposureRun, ExposureStep, PanelState } from './api/types';

/** Some drivers repeat the model and firmware in the display name. */
export function deviceName({ name, state }: DeviceSummary) {
  const model = state && 'model' in state ? state.model : null;
  const suffix = model && ` (${model})`;
  return suffix && name.endsWith(suffix) ? name.slice(0, -suffix.length) : name;
}

export function activeLoop(loops: readonly CameraLoop[], camera?: string) {
  return loops.find(p => (!camera || p.request.camera === camera) &&
    (p.stage.stage === 'running' || p.stage.stage === 'finishing'));
}

/** The filters before a camera. */
export function filtersOf(devices: readonly DeviceSummary[], camera: string): string[] {
  const through = devices.find((d) => d.id === camera)?.looks_through ?? [];
  const wheel = devices.find((d) => d.class === 'filter_wheel' && through.includes(d.id));
  return wheel?.state?.class === 'filter_wheel' ? wheel.state.slots : [];
}

/** The camera with the most equipment before it, which is not the guide
 *  camera. */
export const mostEquipped = <T extends DeviceSummary>(cameras: readonly T[]) =>
  [...cameras].sort((a, b) => b.looks_through.length - a.looks_through.length)[0];

/** A URL takes priority. Otherwise follow an active run, then the main camera. */
export function cameraFor<T extends DeviceSummary>(
  cameras: readonly T[],
  runs: readonly ExposureRun[],
  chosen?: string,
): T | undefined {
  if (chosen) return cameras.find((c) => c.id === chosen);
  const active = cameras.find((c) => runs.some((r) => r.request.camera === c.id && !runEnded(r.stage)));
  return active ?? mostEquipped(cameras);
}

/** Show the next required action. The owner rechecks at the shutter. */
export function panelBlock(devices: readonly DeviceSummary[], camera: string | null | undefined, step?: Pick<ExposureStep, 'image_type' | 'auto_flat'>) {
  const path = devices.find(d => d.id === camera)?.looks_through;
  const panel = devices.find(d => d.class === 'cover_calibrator' && path?.includes(d.id));
  if (!panel) return null;
  const state = panel.state?.class === 'cover_calibrator' ? panel.state : null;
  if (!state || panel.connection.state !== 'connected') return 'Check panel';
  if (panel.running || state.cover === 'moving' || state.lamp === 'changing') return 'Wait for panel';
  const off = state.lamp === 'absent' || (state.lamp === 'off' && state.brightness === 0);
  const lit = state.lamp === 'ready' && (state.brightness ?? 0) > 0;
  const closed = state.cover === 'absent' || state.cover === 'closed';
  if (step?.image_type === 'flat') {
    if (step.auto_flat?.brightness != null) {
      if (state.lamp === 'absent') return 'Connect a lamp';
      if (!closed) return 'Close cover';
      if (!off && !lit) return 'Check lamp';
      return (state.max_brightness ?? 0) >= step.auto_flat.brightness ? null : 'Check brightness';
    }
    if (step.auto_flat?.source === 'panel' && state.lamp !== 'absent') {
      if (!closed) return 'Close cover';
      return lit ? null : 'Light panel';
    }
    if (!step.auto_flat && closed && lit) return null;
  }
  if (!off) return 'Turn lamp off';
  if (step?.image_type === 'dark' || step?.image_type === 'bias') return closed ? null : 'Close cover';
  return state.cover === 'absent' || state.cover === 'open' ? null : 'Open cover';
}

export function panelStatus(state: PanelState) {
  const { cover, lamp, brightness } = state;
  return [
    cover !== 'absent' && `Cover ${cover}`,
    lamp !== 'absent' && (lamp === 'ready' && brightness != null ? `Lamp ${brightness}` : `Lamp ${lamp}`),
  ].filter(Boolean).join(' · ');
}
