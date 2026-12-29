import type { DeviceReservation, DeviceSummary, Session } from './api/types';

export function owns(session: Session | null, hold: DeviceReservation) {
  const actor = hold.actor;
  return actor.source === (session?.live ? 'live' : 'console') &&
    actor.account === (session?.name ?? null) && actor.token_label == null;
}

export function equipment(devices: readonly DeviceSummary[], camera?: string | null, guide?: string) {
  const paths = devices.filter(d => d.id === camera || d.id === guide);
  return devices.filter(d => paths.some(c => c.id === d.id || c.looks_through.includes(d.id)));
}

export function reserved(devices: readonly DeviceSummary[], camera?: string | null, guide?: string) {
  return equipment(devices, camera, guide).some(d => !!d.reservation);
}

export function pathBlocked(devices: readonly DeviceSummary[], camera: string, session: Session | null) {
  return equipment(devices, camera).some(d => blocked(session, d.reservation));
}

export function blocked(session: Session | null, hold?: DeviceReservation) {
  return !!hold && (!hold.ready || !owns(session, hold));
}
