import type { CameraState, ExposureSettings, Region } from './api/types';

function gcd(a: number, b: number): number {
  return b ? gcd(b, a % b) : a;
}

export function regionLimits(camera: CameraState, bin: number) {
  const r = camera.modes.region;
  if (!r) return null;
  const width = Math.floor(camera.width / bin);
  const height = Math.floor(camera.height / bin);
  const dx = r.width_step;
  const dy = r.height_step;
  const full: Region = { x: 0, y: 0, width: width - width % dx, height: height - height % dy };
  const minW = Math.ceil(r.min_width / bin / dx) * dx;
  const minH = Math.ceil(r.min_height / bin / dy) * dy;
  const stepX = r.x_alignment / gcd(bin, r.x_alignment);
  const stepY = r.y_alignment / gcd(bin, r.y_alignment);
  return { full, width, height, minW, minH, stepX, stepY, dx, dy };
}

export function cameraProblem(camera: CameraState | undefined, s?: ExposureSettings) {
  if (!s) return;
  if (!camera) return 'Connect camera';
  const { modes } = camera;
  const bin = s.bin ?? modes.bins[0];
  if (!modes.bins.includes(bin)) return 'Check binning';
  if (s.readout_mode != null && !modes.readout_modes.includes(s.readout_mode)) return 'Check readout';
  for (const key of ['gain', 'offset'] as const) {
    const n = s[key];
    const control = camera[key];
    if (n != null && (!control || !Number.isInteger(n) || n < control.min || n > control.max)) {
      return 'Check ' + key;
    }
  }
  if (!s.region) return;
  const limits = regionLimits(camera, bin);
  if (!limits) return 'Use full frame';
  const { x, y, width, height } = s.region;
  if (![x, y, width, height].every(Number.isInteger)
    || x < 0 || y < 0 || x % limits.stepX || y % limits.stepY
    || width < limits.minW || height < limits.minH || width % limits.dx || height % limits.dy
    || x + width > limits.width || y + height > limits.height) return 'Check crop';
}

export function cameraSummary(s?: ExposureSettings) {
  if (!s) return '';
  return [
    s.gain != null && 'Gain ' + s.gain,
    s.offset != null && 'Offset ' + s.offset,
    s.bin && s.bin + '×' + s.bin,
    s.readout_mode != null && 'Mode ' + s.readout_mode,
    s.region && Number.isFinite(s.region.width + s.region.height) && s.region.width + '×' + s.region.height,
  ].filter(Boolean).join(' · ');
}
