import type {
  CameraSetup,
  FocusDirection,
  FoundCamera,
  FoundEquipment,
  MountConnection,
  MountMake,
  Setup,
} from './api/types';

/** A setup as its form has it: a part that is off keeps its fields. */
export interface SetupDraft {
  simulate: boolean;
  mount: {
    on: boolean;
    make: MountMake;
    by: MountConnection['by'];
    port: string;
    baud: string;
    address: string;
    latitude: string;
    longitude: string;
    stopAfter: string;
  };
  main: CameraDraft;
  guide: CameraDraft;
  focuser: { on: boolean; serial: string; approach: FocusDirection; overshoot: string };
  wheel: { on: boolean; serial: string; filters: string };
}

export interface CameraDraft {
  on: boolean;
  model: string;
  serial: string;
  direct: boolean;
}

const cameraDraft = (camera: CameraSetup | null): CameraDraft => ({
  on: camera !== null,
  model: camera?.model ?? '',
  serial: camera?.serial ?? '',
  direct: camera?.direct_usb ?? false,
});

export function draftOf({ simulate, mount, main_camera, guide_camera, focuser, filter_wheel }: Setup): SetupDraft {
  const connection = mount?.connection;
  return {
    simulate,
    mount: {
      on: mount !== null,
      make: mount?.make ?? 'zwo',
      by: connection?.by ?? 'serial',
      port: connection?.by === 'serial' ? connection.port : '',
      baud: connection?.by === 'serial' ? String(connection.baud ?? '') : '',
      address: connection?.by === 'network' ? connection.address : '',
      latitude: String(mount?.latitude ?? ''),
      longitude: String(mount?.longitude ?? ''),
      stopAfter: String(mount?.stop_after_minutes ?? 5),
    },
    main: cameraDraft(main_camera),
    guide: cameraDraft(guide_camera),
    focuser: {
      on: focuser !== null,
      serial: focuser?.serial ?? '',
      approach: focuser?.approach ?? 'outward',
      overshoot: String(focuser?.overshoot ?? 100),
    },
    wheel: {
      on: filter_wheel !== null,
      serial: filter_wheel?.serial ?? '',
      filters: filter_wheel?.filters.join(', ') ?? '',
    },
  };
}

/** A number within limits, or why it is none. */
function number(text: string, what: string, least: number, most: number): number {
  const value = Number(text.trim().replace('−', '-'));
  if (!text.trim() || !(value >= least && value <= most)) {
    throw new Error(`${what} is a number from ${least} to ${most}.`);
  }
  return value;
}

function whole(text: string, what: string): number {
  if (!/^\d{1,9}$/.test(text.trim())) throw new Error(`${what} is a whole number.`);
  return Number(text);
}

const cameraOf = ({ on, model, serial, direct }: CameraDraft): CameraSetup | null =>
  on ? { model: model.trim(), serial: serial.trim() || null, direct_usb: direct } : null;

function connectionOf({ by, port, baud, address }: SetupDraft['mount']): MountConnection {
  switch (by) {
    case 'serial':
      return { by, port: port.trim(), baud: baud.trim() ? whole(baud, 'The rate') : null };
    case 'network':
      return { by, address: address.trim() };
    case 'simulated':
      return { by };
  }
}

/** What a form asks for. Throws what is wrong with it; the daemon checks
 *  the rest. */
export function setupOf({ simulate, mount, main, guide, focuser, wheel }: SetupDraft): Setup {
  if (simulate) {
    return { simulate, mount: null, main_camera: null, guide_camera: null, focuser: null, filter_wheel: null };
  }
  return {
    simulate,
    mount: mount.on
      ? {
          make: mount.make,
          connection: connectionOf(mount),
          latitude: number(mount.latitude, 'The latitude', -90, 90),
          longitude: number(mount.longitude, 'The longitude', -180, 180),
          stop_after_minutes: whole(mount.stopAfter, 'The time to track without the daemon'),
        }
      : null,
    main_camera: cameraOf(main),
    guide_camera: cameraOf(guide),
    focuser: focuser.on
      ? {
          serial: focuser.serial.trim() || null,
          approach: focuser.approach,
          overshoot: whole(focuser.overshoot, 'The overshoot'),
        }
      : null,
    filter_wheel: wheel.on
      ? {
          serial: wheel.serial.trim() || null,
          filters: wheel.filters.trim() ? wheel.filters.split(',').map((name) => name.trim()) : [],
        }
      : null,
  };
}

/** The camera with this model, spoken to in a way the search found it. */
export function withModel(camera: CameraDraft, model: string, found: readonly FoundCamera[]): CameraDraft {
  const ways = found.filter((f) => f.model === model).map((f) => f.direct_usb);
  return { ...camera, model, direct: ways.length === 1 ? ways[0] : camera.direct };
}

/** What a search found, a line for each kind. */
export function foundLines({ cameras, focusers, filter_wheels, serial_ports }: FoundEquipment): string[] {
  const list = (what: string, names: string[]) => `${what}: ${names.join(', ') || 'none'}`;
  return [
    list('Cameras', [...new Set(cameras.map((c) => c.model))]),
    list('ZWO focusers', focusers),
    list('ZWO filter wheels', filter_wheels),
    list(
      'Serial ports',
      serial_ports.map(({ port, what }) => (what ? `${port} (${what})` : port)),
    ),
  ];
}
