import type { DeviceSummary } from './api/types';

export const findingHome = (device: DeviceSummary) => device.class === 'mount' &&
  (device.running?.command === 'find_home' || device.held_by === 'Find home');

export const homeBlocked = (device: DeviceSummary) => !!device.position_check || findingHome(device) ||
  (!!device.home && (device.home.finished_at_ms === null || device.home.reason !== null ||
    device.home.position === null || device.home.position === 'unknown'));
