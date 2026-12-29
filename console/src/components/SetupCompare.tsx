import type { DriverChoice, Setup } from '../api/types';
import { starProfiles } from '../format';

const make = { zwo: 'ZWO AM', ioptron: 'iOptron', skywatcher: 'Sky-Watcher', ten_micron: '10Micron', other: '' };
const join = (...parts: (string | false | null | undefined)[]) => parts.filter(Boolean).join(' · ');

function driver(choice?: DriverChoice) {
  switch (choice?.via) {
    case 'ascom': return `ASCOM · ${choice.device.prog_id} · ${choice.device.bits}-bit`;
    case 'alpaca': return `Alpaca · ${choice.device.address} · #${choice.device.number}`;
    case 'indi': return `INDI · ${choice.address} · ${choice.device}`;
    default: return 'regain';
  }
}

function parts(s: Setup): Record<keyof Setup, string> {
  const { power, panel, mount, clearance: c, optics, rotator: r, focuser: f, filter_wheel: wheel } = s;
  const camera = (cam: Setup['main_camera']) => cam
    ? join(cam.model, driver(cam.driver), cam.serial, cam.direct_usb && 'USB') : '';
  const link = mount?.connection;
  const via = link?.by === 'driver' ? driver(link.driver)
    : link?.by === 'network' ? link.address
    : link?.by === 'serial' ? join(link.port, link.baud ? `${link.baud} baud` : '') : 'Simulated';
  const travel = r?.travel;
  const motor = r?.ascom ? driver({ via: 'ascom', device: r.ascom })
    : r?.alpaca ? driver({ via: 'alpaca', device: r.alpaca }) : 'Simulated';
  return {
    simulate: s.simulate ? 'Simulated' : 'Hardware',
    image_format: (s.image_format ?? 'fits').toUpperCase(),
    mount: mount ? join(make[mount.make], via, `${mount.latitude}°, ${mount.longitude}°`, `Stop after ${mount.stop_after_minutes} min`) : '',
    clearance: c ? join(
      `Alt ${c.min_altitude}° to ${c.max_altitude}°`, `Dec ${c.min_declination}° to ${c.max_declination}°`,
      c.home_clear && 'Home clear', c.allow_assumed && 'Allow assumed',
      c.pier && `East ${c.pier.east_min} to ${c.pier.east_max} h · West ${c.pier.west_min} to ${c.pier.west_max} h`,
      c.horizon.length > 0 && 'Horizon ' + c.horizon.map(p => `${p.azimuth}° / ${p.altitude}°`).join(', '),
    ) : '',
    main_camera: camera(s.main_camera), guide_camera: camera(s.guide_camera),
    focuser: f ? join(driver(f.driver), f.serial, `${f.approach} · ${f.overshoot} steps`) : '',
    filter_wheel: wheel ? join(driver(wheel.driver), wheel.serial, wheel.filters.join(', ')) : '',
    power: power ? join(power.driver.via === 'simulator' ? 'Simulated' : driver(power.driver),
      ...(power.outputs.length ? power.outputs.map(c => c.device + ' · #' + c.id + ' ' + c.name) : ['Read only'])) : '',
    panel: panel?.driver === 'ofp2' ? join('OFP2', panel.serial)
      : panel?.driver === 'ascom' ? driver({ via: 'ascom', device: panel.device })
      : panel?.driver === 'alpaca' ? driver({ via: 'alpaca', device: panel.device }) : panel ? 'Simulated' : '',
    rotator: travel ? join(motor, `${travel.min_degrees}° to ${travel.max_degrees}°`, travel.reversed && 'Reversed') : '',
    optics: optics ? join(optics.telescope, optics.focal_length_mm ? `Focal ${optics.focal_length_mm} mm` : '',
      optics.aperture_mm ? `Aperture ${optics.aperture_mm} mm` : '',
      starProfiles[optics.star_profile ?? 'standard'],
      ...Object.entries(optics.bandpass_nm).map(([filter, width]) => `${filter} ${width} nm`)) || 'Default' : '',
  };
}

const labels: Record<keyof Setup, string> = {
  simulate: 'Rig', image_format: 'Local files', mount: 'Mount', clearance: 'Mount limits', main_camera: 'Main camera', guide_camera: 'Guide camera',
  focuser: 'Focuser', filter_wheel: 'Filter wheel', rotator: 'Rotator', panel: 'Flat panel', power: 'Power', optics: 'Optics',
};

export default function SetupCompare({ current, saved }: { current: Setup; saved: Setup }) {
  const before = parts(current);
  const after = parts(saved);
  const keys = Object.keys(labels) as (keyof Setup)[];
  const changes = keys.filter(key => key === 'image_format' ? before[key] !== after[key]
    : JSON.stringify(current[key]) !== JSON.stringify(saved[key]));
  return (
    <>
      {changes.length ? (
        <table className="setup-diff" aria-label="Setup changes">
          <thead><tr><th>Change</th><th>Current</th><th>Saved</th></tr></thead>
          <tbody>{changes.map(key => (
            <tr key={key}>
              <th scope="row">{labels[key]}</th>
              <td>{before[key] || '—'}</td>
              <td>{after[key] || '—'}</td>
            </tr>
          ))}</tbody>
        </table>
      ) : <p className="muted">Matches current rig</p>}
      <details>
        <summary>All settings</summary>
        <dl>{keys.filter(key => after[key]).map(key => (
          <div key={key}><dt>{labels[key]}</dt><dd>{after[key]}</dd></div>
        ))}</dl>
      </details>
    </>
  );
}
