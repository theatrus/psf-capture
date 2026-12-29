import { describe, expect, it } from 'vitest';
import type { Setup } from './api/types';
import { draftOf, foundLines, setupOf, withModel } from './setup';

const NOTHING: Setup = {
  simulate: false,
  mount: null,
  main_camera: null,
  guide_camera: null,
  focuser: null,
  filter_wheel: null,
};
const RIG: Setup = {
  simulate: false,
  mount: {
    make: 'ioptron',
    connection: { by: 'serial', port: 'COM4', baud: 115200 },
    latitude: -33.9,
    longitude: 18.4,
    stop_after_minutes: 20,
  },
  main_camera: { model: 'ZWO ASI2600MM Pro', serial: null, direct_usb: false },
  guide_camera: { model: 'ZWO ASI220MM Mini', serial: '01', direct_usb: true },
  focuser: { serial: null, approach: 'inward', overshoot: 0 },
  filter_wheel: { serial: '02', filters: ['L', 'R', 'Ha 3nm'] },
};

describe('the setup’s form', () => {
  it('keeps power approvals with a named rig and preserves read-only switches', () => {
    const drivers = [
      { via: 'simulator' } as const,
      { via: 'alpaca', device: { address: 'switch.local:11111', number: 1 } } as const,
      { via: 'ascom', device: { prog_id: 'ASCOM.Simulator.Switch', bits: 32 } } as const,
    ];
    for (const driver of drivers) {
      for (const outputs of [[], [{ device: 'Pier', id: 1, name: 'Fan' }]]) {
        const setup = { ...NOTHING, simulate: driver.via === 'simulator', power: { driver, outputs } };
        expect(setupOf(draftOf(setup))).toEqual(setup);
      }
    }
  });

  it('gives back the setup it was made from', () => {
    for (const setup of [NOTHING, RIG, { ...NOTHING, simulate: true },
      { ...RIG, image_format: 'xisf' as const }, { ...NOTHING, simulate: true, image_format: 'xisf' as const }]) {
      expect(setupOf(draftOf(setup))).toEqual(setup);
    }
    const network = { ...RIG.mount!, connection: { by: 'network' as const, address: '10.0.0.5:8899' } };
    expect(setupOf(draftOf({ ...RIG, mount: network })).mount).toEqual(network);
    // the fields of the rest are kept in the form, and not sent
    expect(setupOf({ ...draftOf(RIG), simulate: true })).toEqual({ ...NOTHING, simulate: true });
  });

  it('preserves each selected driver across edits', () => {
    const driver = { via: 'alpaca' as const, device: { address: 'scope:11111', number: 0 } };
    const rig = {
      ...RIG,
      main_camera: { model: 'Main camera', serial: null, direct_usb: false, driver },
      focuser: { ...RIG.focuser!, driver, serial: null },
      filter_wheel: { ...RIG.filter_wheel!, driver, serial: null },
    };
    expect(setupOf(draftOf(rig))).toEqual(rig);
    const draft = draftOf(rig);
    draft.main.driver.address = '';
    expect(() => setupOf(draft)).toThrow('host and port');
  });

  it('keeps measured optics and unique filter names with the main camera', () => {
    const optics = { telescope: 'ED', focal_length_mm: 600, aperture_mm: 100, bandpass_nm: { R: 90, Ha: 3 } };
    for (const setup of [{ ...RIG, optics }, { ...NOTHING, simulate: true, optics }]) {
      expect(setupOf(draftOf(setup))).toEqual(setup);
    }
    for (const star_profile of ['widefield', 'longfocal'] as const) {
      const configured = { ...RIG, optics: { ...optics, star_profile } };
      expect(setupOf(draftOf(configured))).toEqual(configured);
    }
    const draft = draftOf({ ...RIG, optics });
    expect(draft.optics.stars).toBe('standard');
    draft.optics.filters.push({ filter: 'Ha ', width: '5' });
    expect(() => setupOf(draft)).toThrow('Duplicate filter');
    draft.optics.filters.pop();
    draft.optics.focal = '0';
    expect(() => setupOf(draft)).toThrow('Focal length');
    draft.main.on = false;
    expect(setupOf(draft).optics).toBeUndefined();
  });

  it('keeps horizon, home and pier limits with the mount', () => {
    const clearance = {
      min_altitude: 5, max_altitude: 88, min_declination: -70, max_declination: 90,
      horizon: [{ azimuth: 10, altitude: 13 }, { azimuth: 300, altitude: 17 }],
      pier: { east_min: -1, east_max: 6, west_min: -7, west_max: 0.25 },
      allow_assumed: false, home_clear: true,
    };
    for (const setup of [{ ...RIG, clearance }, { ...NOTHING, simulate: true, clearance }]) {
      expect(setupOf(draftOf(setup))).toEqual(setup);
    }
    const draft = draftOf({ ...RIG, clearance });
    draft.clearance.eastMin = '7';
    expect(() => setupOf(draft)).toThrow('East pier');
    draft.clearance.pier = false;
    expect(setupOf(draft).clearance?.pier).toBeNull();
    draft.clearance.horizon.reverse();
    expect(() => setupOf(draft)).toThrow('increasing azimuths');
    draft.mount.on = false;
    expect(setupOf(draft).clearance).toBeUndefined();
  });

  it('keeps local Windows driver IDs without a network address or USB serial', () => {
    const via = 'ascom' as const;
    const camera = { prog_id: 'ASCOM.Simulator.Camera', bits: 32 };
    const rotator = { prog_id: 'ASCOM.Simulator.Rotator', bits: 64 };
    const travel = { min_degrees: 20, max_degrees: 275, reversed: true };
    const rig = {
      ...NOTHING,
      main_camera: { model: 'Local camera', driver: { via, device: camera }, serial: null, direct_usb: false },
      rotator: { travel, ascom: rotator, alpaca: null },
    };
    const draft = draftOf(rig);
    expect(setupOf(draft)).toEqual(rig);
    expect(setupOf({ ...draft, simulate: true }).rotator).toEqual({ travel, alpaca: null });
    draft.main.driver.ascom = undefined;
    expect(() => setupOf(draft)).toThrow('Select an ASCOM driver');
  });

  it('retains exact INDI device names and requires an address', () => {
    const driver = { via: 'indi' as const, address: 'rig:7624', device: 'CCD Simulator' };
    const setup = { ...NOTHING, main_camera: { model: driver.device, driver, serial: null, direct_usb: false } };
    const draft = draftOf(setup);
    expect(setupOf(draft)).toEqual(setup);
    draft.main.driver.name = '  ';
    expect(() => setupOf(draft)).toThrow('INDI device name');
    draft.main.driver.address = '';
    expect(() => setupOf(draft)).toThrow('host and port');
  });

  it('switches between native and bridged mounts without carrying over the native port', () => {
    const draft = draftOf(RIG);
    draft.mount.driver = { via: 'indi', address: 'rig:7624', name: 'Telescope Simulator', number: '0' };
    const bridged = setupOf(draft);
    expect(bridged.mount).toEqual({
      ...RIG.mount, make: 'other',
      connection: { by: 'driver', driver: { via: 'indi', address: 'rig:7624', device: 'Telescope Simulator' } },
    });
    expect(setupOf(draftOf(bridged))).toEqual(bridged);
    draft.mount.driver.via = 'native';
    expect(setupOf(draft)).toEqual(RIG);
  });

  it('keeps panel identities separate and never connects hardware in simulation', () => {
    for (const panel of [
      { driver: 'ofp2', serial: '01' },
      { driver: 'alpaca', device: { address: '127.0.0.1:11111', number: 2 } },
      { driver: 'ascom', device: { prog_id: 'ASCOM.Simulator.CoverCalibrator', bits: 32 } },
    ] as const) {
      const setup: Setup = { ...RIG, panel };
      const draft = draftOf(setup);
      expect(setupOf(draft).panel).toEqual(panel);
      expect(setupOf({ ...draft, simulate: true }).panel).toEqual({ driver: 'simulator' });
      expect(setupOf({ ...draft, main: { ...draft.main, on: false } }).panel).toBeUndefined();
    }
    const panel = draftOf(RIG);
    panel.panel.on = true;
    expect(() => setupOf(panel)).toThrow('OFP2 serial');
  });

  it('keeps a simulated rotator offline and rejects reversed travel bounds', () => {
    const travel = { min_degrees: 10, max_degrees: 175, reversed: true };
    const setup = { ...RIG, rotator: { travel, alpaca: { address: '127.0.0.1:11111', number: 1 } } };
    const draft = draftOf(setup);
    expect(setupOf(draft)).toEqual(setup);
    expect(setupOf({ ...draft, simulate: true }).rotator).toEqual({ travel, alpaca: null });
    draft.rotator.max = '5';
    expect(() => setupOf(draft)).toThrow('Rotator minimum');
  });

  it('says what is wrong with a number', () => {
    const draft = draftOf(RIG);
    const at = (latitude: string) => () => setupOf({ ...draft, mount: { ...draft.mount, latitude } });
    expect(at(' −12.5 ')().mount?.latitude).toBe(-12.5);
    expect(at('')).toThrow('The latitude is a number from -90 to 90.');
    expect(at('95')).toThrow('latitude');
    expect(at('40N')).toThrow('latitude');
    const overshoot = { ...draft, focuser: { ...draft.focuser, overshoot: '1.5' } };
    expect(() => setupOf(overshoot)).toThrow('The overshoot is a whole number.');
  });

  it('speaks to a camera in the only way it was found', () => {
    const camera = draftOf(NOTHING).main;
    const found = [
      { model: 'A', direct_usb: true },
      { model: 'B', direct_usb: false },
      { model: 'B', direct_usb: true },
    ];
    expect(withModel(camera, 'A', found)).toMatchObject({ model: 'A', direct: true });
    expect(withModel(camera, 'B', found).direct).toBe(false);
    expect(withModel({ ...camera, direct: true }, 'C', found).direct).toBe(true);
    const lines = foundLines({
      cameras: found,
      focusers: [],
      filter_wheels: ['02'],
      serial_ports: [
        { port: 'COM4', what: 'iOptron' },
        { port: 'COM5', what: '' },
      ],
      problems: [],
    });
    expect(lines).toEqual([
      'Cameras: A, B',
      'ZWO focusers: none',
      'ZWO filter wheels: 02',
      'Serial ports: COM4 (iOptron), COM5',
    ]);
  });
});
