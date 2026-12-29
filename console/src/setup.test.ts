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
  it('gives back the setup it was made from', () => {
    for (const setup of [NOTHING, RIG, { ...NOTHING, simulate: true }]) {
      expect(setupOf(draftOf(setup))).toEqual(setup);
    }
    const network = { ...RIG.mount!, connection: { by: 'network' as const, address: '10.0.0.5:8899' } };
    expect(setupOf(draftOf({ ...RIG, mount: network })).mount).toEqual(network);
    // the fields of the rest are kept in the form, and not sent
    expect(setupOf({ ...draftOf(RIG), simulate: true })).toEqual({ ...NOTHING, simulate: true });
  });

  it('keeps measured optics and unique filter names with the main camera', () => {
    const optics = { telescope: 'ED', focal_length_mm: 600, aperture_mm: 100, bandpass_nm: { R: 90, Ha: 3 } };
    for (const setup of [{ ...RIG, optics }, { ...NOTHING, simulate: true, optics }]) {
      expect(setupOf(draftOf(setup))).toEqual(setup);
    }
    const draft = draftOf({ ...RIG, optics });
    draft.optics.filters.push({ filter: 'Ha ', width: '5' });
    expect(() => setupOf(draft)).toThrow('Duplicate filter');
    draft.optics.filters.pop();
    draft.optics.focal = '0';
    expect(() => setupOf(draft)).toThrow('Focal length');
    draft.main.on = false;
    expect(setupOf(draft).optics).toBeUndefined();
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
