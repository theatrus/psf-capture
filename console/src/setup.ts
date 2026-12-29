import type {
  AscomAddress,
  CameraSetup,
  DriverChoice,
  FocusDirection,
  FoundCamera,
  FoundEquipment,
  MountConnection,
  MountMake,
  MountLimits,
  PowerOutput,
  PowerDriver,
  Setup,
  StarProfile,
} from './api/types';

/** A setup as its form has it: a part that is off keeps its fields. */
export interface SetupDraft {
  simulate: boolean;
  imageFormat: NonNullable<Setup['image_format']>;
  power: { on: boolean; driver: DriverDraft; outputs: PowerOutput[] };
  panel: { on: boolean; driver: DriverDraft; serial: string };
  rotator: { on: boolean; driver: DriverDraft; min: string; max: string; reversed: boolean };
  clearance: {
    on: boolean;
    minAlt: string;
    maxAlt: string;
    minDec: string;
    maxDec: string;
    horizon: { azimuth: string; altitude: string }[];
    pier: boolean;
    eastMin: string;
    eastMax: string;
    westMin: string;
    westMax: string;
    home: boolean;
    assumed: boolean;
  };
  optics: {
    on: boolean;
    stars: StarProfile;
    name: string;
    focal: string;
    aperture: string;
    filters: { filter: string; width: string }[];
  };
  mount: {
    on: boolean;
    make: MountMake;
    driver: DriverDraft;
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
  focuser: { on: boolean; driver: DriverDraft; serial: string; approach: FocusDirection; overshoot: string };
  wheel: { on: boolean; driver: DriverDraft; serial: string; filters: string };
}

export interface DriverDraft {
  via: DriverChoice['via'] | 'native';
  ascom?: AscomAddress;
  address: string;
  number: string;
  name: string;
}

export const driverDraft = (driver?: DriverChoice, name = ''): DriverDraft => ({
  via: driver?.via ?? 'native',
  address: driver?.via === 'indi' ? driver.address : driver?.via === 'alpaca' ? driver.device.address : '',
  ...(driver?.via === 'ascom' && { ascom: driver.device }),
  number: String(driver?.via === 'alpaca' ? driver.device.number : 0),
  name: driver?.via === 'indi' ? driver.device : driver ? name : '',
});

export interface CameraDraft {
  driver: DriverDraft;
  on: boolean;
  model: string;
  serial: string;
  direct: boolean;
}

const cameraDraft = (camera: CameraSetup | null): CameraDraft => ({
  on: camera !== null,
  driver: driverDraft(camera?.driver, camera?.model),
  model: camera?.driver ? '' : camera?.model ?? '',
  serial: camera?.serial ?? '',
  direct: camera?.direct_usb ?? false,
});

export function draftOf({ simulate, image_format, power, panel, rotator, clearance, optics, mount, main_camera, guide_camera, focuser, filter_wheel }: Setup): SetupDraft {
  const connection = mount?.connection;
  return {
    simulate,
    imageFormat: image_format ?? 'fits',
    power: {
      on: !!power,
      driver: driverDraft(power?.driver && power.driver.via !== 'simulator'
        ? power.driver : { via: 'alpaca', device: { address: '', number: 0 } }),
      outputs: power?.outputs ?? [],
    },
    panel: {
      on: !!panel,
      driver: driverDraft(panel?.driver === 'ascom' ? { via: 'ascom', device: panel.device }
        : panel?.driver === 'alpaca' ? { via: 'alpaca', device: panel.device } : undefined),
      serial: panel?.driver === 'ofp2' ? panel.serial : '',
    },
    rotator: {
      on: !!rotator,
      driver: driverDraft(rotator?.ascom
        ? { via: 'ascom', device: rotator.ascom }
        : { via: 'alpaca', device: rotator?.alpaca ?? { address: '', number: 0 } }),
      min: String(rotator?.travel.min_degrees ?? 0),
      max: String(rotator?.travel.max_degrees ?? 360),
      reversed: rotator?.travel.reversed ?? false,
    },
    clearance: {
      on: !!clearance,
      minAlt: String(clearance?.min_altitude ?? 0),
      maxAlt: String(clearance?.max_altitude ?? 90),
      minDec: String(clearance?.min_declination ?? -90),
      maxDec: String(clearance?.max_declination ?? 90),
      horizon: (clearance?.horizon ?? []).map((p) => ({ azimuth: String(p.azimuth), altitude: String(p.altitude) })),
      pier: !!clearance?.pier,
      eastMin: String(clearance?.pier?.east_min ?? -12),
      eastMax: String(clearance?.pier?.east_max ?? 12),
      westMin: String(clearance?.pier?.west_min ?? -12),
      westMax: String(clearance?.pier?.west_max ?? 12),
      home: clearance?.home_clear ?? false,
      assumed: clearance?.allow_assumed ?? false,
    },
    optics: {
      on: !!optics,
      stars: optics?.star_profile ?? 'standard',
      name: optics?.telescope ?? '',
      focal: String(optics?.focal_length_mm ?? ''),
      aperture: String(optics?.aperture_mm ?? ''),
      filters: Object.entries(optics?.bandpass_nm ?? {}).map(([filter, width]) => ({ filter, width: String(width) })),
    },
    mount: {
      on: mount !== null,
      make: mount?.make === 'other' ? 'zwo' : mount?.make ?? 'zwo',
      driver: driverDraft(connection?.by === 'driver' ? connection.driver : undefined),
      by: connection?.by === 'driver' ? 'serial' : connection?.by ?? 'serial',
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
      driver: driverDraft(focuser?.driver),
      serial: focuser?.serial ?? '',
      approach: focuser?.approach ?? 'outward',
      overshoot: String(focuser?.overshoot ?? 100),
    },
    wheel: {
      on: filter_wheel !== null,
      driver: driverDraft(filter_wheel?.driver),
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

export function driverOf(d: DriverDraft): DriverChoice | undefined {
  if (d.via === 'native') return undefined;
  if (d.via === 'ascom') {
    if (!d.ascom) throw new Error('Select an ASCOM driver');
    return { via: d.via, device: d.ascom };
  }
  if (!d.address.trim()) throw new Error('Enter host and port');
  if (d.via === 'indi') {
    if (!d.name.trim()) throw new Error('Enter the INDI device name');
    return { via: d.via, address: d.address.trim(), device: d.name.trim() };
  }
  return { via: d.via, device: { address: d.address.trim(), number: whole(d.number, 'Device number') } };
}

function cameraOf({ on, model, serial, direct, driver }: CameraDraft): CameraSetup | null {
  if (!on) return null;
  const selected = driverOf(driver);
  if (selected) return { model: driver.name.trim() || driver.ascom?.prog_id || `Alpaca camera #${driver.number}`, driver: selected, serial: null, direct_usb: false };
  return { model: model.trim(), serial: serial.trim() || null, direct_usb: direct };
}

function accessory(driver: DriverDraft, serial: string) {
  const selected = driverOf(driver);
  return selected ? { driver: selected, serial: null } : { serial: serial.trim() || null };
}

function connectionOf({ by, port, baud, address, driver }: SetupDraft['mount']): MountConnection {
  const selected = driverOf(driver);
  if (selected) return { by: 'driver', driver: selected };
  switch (by) {
    case 'driver':
      throw new Error('Choose a mount driver');
    case 'serial':
      return { by, port: port.trim(), baud: baud.trim() ? whole(baud, 'The rate') : null };
    case 'network':
      return { by, address: address.trim() };
    case 'simulated':
      return { by };
  }
}

export function limitsOf(c: SetupDraft['clearance']): MountLimits {
  function range(min: string, max: string, name: string, bound: number) {
    const low = number(min, name, -bound, bound);
    const high = number(max, name, -bound, bound);
    if (low >= high) throw new Error(`${name} minimum must be below maximum.`);
    return [low, high] as const;
  }
  const [min_altitude, max_altitude] = range(c.minAlt, c.maxAlt, 'Altitude', 90);
  const [min_declination, max_declination] = range(c.minDec, c.maxDec, 'Declination', 90);
  if (c.horizon.length > 720) throw new Error('Use up to 720 horizon points.');
  let last = -1;
  const horizon = c.horizon.map((point) => {
    const azimuth = number(point.azimuth, 'Azimuth', 0, 360);
    if (azimuth <= last || azimuth >= 360) throw new Error('Enter increasing azimuths below 360°.');
    last = azimuth;
    return { azimuth, altitude: number(point.altitude, 'Horizon', -90, 90) };
  });
  let pier: MountLimits['pier'] = null;
  if (c.pier) {
    const [east_min, east_max] = range(c.eastMin, c.eastMax, 'East pier', 12);
    const [west_min, west_max] = range(c.westMin, c.westMax, 'West pier', 12);
    pier = { east_min, east_max, west_min, west_max };
  }
  return { min_altitude, max_altitude, min_declination, max_declination, horizon, pier,
    home_clear: c.home, allow_assumed: c.assumed };
}

export function powerDriver(draft: SetupDraft['power'], simulate: boolean): PowerDriver {
  if (simulate) return { via: 'simulator' };
  const driver = driverOf(draft.driver);
  if (driver?.via === 'alpaca' || driver?.via === 'ascom') return driver;
  throw new Error('Select a switch');
}

function panelOf(p: SetupDraft['panel']): Pick<Setup, 'panel'> {
  if (!p.on) return {};
  const driver = driverOf(p.driver);
  if (driver?.via === 'ascom') return { panel: { driver: 'ascom', device: driver.device } };
  if (driver?.via === 'alpaca') return { panel: { driver: 'alpaca', device: driver.device } };
  if (driver) throw new Error('Select a panel driver');
  const serial = p.serial.trim();
  if (!serial) throw new Error('Enter the OFP2 serial');
  return { panel: { driver: 'ofp2', serial } };
}

function rotatorOf(r: SetupDraft['rotator'], simulate: boolean): Pick<Setup, 'rotator'> {
  if (!r.on) return {};
  const min_degrees = number(r.min, 'Rotator minimum', 0, 360);
  const max_degrees = number(r.max, 'Rotator maximum', 0, 360);
  if (min_degrees >= max_degrees) throw new Error('Rotator minimum must be below maximum.');
  const selected = simulate ? undefined : driverOf(r.driver);
  const alpaca = selected?.via === 'alpaca' ? selected.device : null;
  const ascom = selected?.via === 'ascom' ? selected.device : undefined;
  if (alpaca && !/^([\w.-]+|\[[\da-f:]+\]):\d+$/i.test(alpaca.address)) throw new Error('Enter the Alpaca host and port.');
  return { rotator: { alpaca, ...(ascom && { ascom }), travel: { min_degrees, max_degrees, reversed: r.reversed } } };
}

function opticsOf(draft: SetupDraft['optics']): Pick<Setup, 'optics'> {
  if (!draft.on) return {};
  const size = (value: string, name: string) => value.trim() ? number(value, name, 0.0001, 1_000_000) : null;
  const widths = new Map<string, number>();
  for (const entry of draft.filters) {
    const name = entry.filter.trim();
    if (!name) throw new Error('Enter a filter name.');
    if (widths.has(name)) throw new Error(`Duplicate filter ${name}.`);
    widths.set(name, number(entry.width, 'Bandwidth', 0.0001, 1_000_000));
  }
  return {
    optics: {
      ...(draft.stars !== 'standard' && { star_profile: draft.stars }),
      telescope: draft.name.trim() || null,
      focal_length_mm: size(draft.focal, 'Focal length'),
      aperture_mm: size(draft.aperture, 'Aperture'),
      bandpass_nm: Object.fromEntries(widths),
    },
  };
}

/** What a form asks for. Throws what is wrong with it; the daemon checks
 *  the rest. */
export function setupOf({ simulate, imageFormat, power, panel, rotator, clearance, optics, mount, main, guide, focuser, wheel }: SetupDraft): Setup {
  const format = imageFormat === 'xisf' ? { image_format: imageFormat } : {};
  const outlets = power.on ? { power: { driver: powerDriver(power, simulate), outputs: power.outputs } } : {};
  if (simulate) {
    return { simulate, ...format, ...outlets, ...rotatorOf(rotator, true), ...(panel.on && { panel: { driver: 'simulator' } }), ...(clearance.on && { clearance: limitsOf(clearance) }), ...opticsOf(optics), mount: null, main_camera: null, guide_camera: null, focuser: null, filter_wheel: null };
  }
  return {
    simulate,
    ...format,
    ...outlets,
    ...(mount.on && clearance.on && { clearance: limitsOf(clearance) }),
    ...(main.on ? opticsOf(optics) : {}),
    ...(main.on ? panelOf(panel) : {}),
    ...(main.on ? rotatorOf(rotator, false) : {}),
    mount: mount.on
      ? {
          make: mount.driver.via === 'native' ? mount.make : 'other',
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
          ...accessory(focuser.driver, focuser.serial),
          approach: focuser.approach,
          overshoot: whole(focuser.overshoot, 'The overshoot'),
        }
      : null,
    filter_wheel: wheel.on
      ? {
          ...accessory(wheel.driver, wheel.serial),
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
