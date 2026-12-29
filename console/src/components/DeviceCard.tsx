import { Camera, Cpu, Crosshair, Disc3, Focus, Plug, RotateCw, Sun } from 'lucide-react';
import type { ReactNode } from 'react';
import { Link } from 'react-router-dom';
import type { CameraState, Cooler, DeviceState, DeviceSummary } from '../api/types';
import { commandText, dms, exposureTime, hms, meridianAt, words } from '../format';
import DeviceAccess from './DeviceAccess';
import { deviceName } from '../rig';
import DeviceControls from './DeviceControls';
import HomeEvidence from './HomeEvidence';
import { findingHome } from '../home';

const ICONS = new Map([
  ['mount', Crosshair],
  ['camera', Camera],
  ['focuser', Focus],
  ['filter_wheel', Disc3],
  ['rotator', RotateCw],
  ['cover_calibrator', Sun],
  ['switch', Plug],
]);

const clock = (at: number) => new Date(at).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' });
const yes = (value: boolean) => (value ? 'Yes' : 'No');
const attention = (text: string) => <span className="attention">{text}</span>;

function coolerText({ target_c, power_percent }: Cooler): string {
  if (target_c === null) return 'Off';
  const power = power_percent === null ? '' : ` · ${power_percent}%`;
  return `${target_c} °C${power}`;
}

function starCount({ last_frame, last_analysis }: CameraState): ReactNode {
  if (last_analysis?.sequence !== last_frame?.sequence) return 'Measuring';
  return last_analysis?.result === 'done' ? last_analysis.stats.star_count : attention('Not measured');
}

function fields(id: string, state: DeviceState): [string, ReactNode][] {
  switch (state.class) {
    case 'mount':
      return [
        ...(state.model ? [['Model', state.model] as [string, ReactNode]] : []),
        ['RA', hms(state.ra_hours)],
        ['Dec', dms(state.dec_degrees)],
        ['Position', state.position_state === 'unknown' ? attention('Unknown') : words(state.position_state)],
        ['Pier side', state.pier_side ? words(state.pier_side) : 'Unknown'],
        ['Tracking', yes(state.tracking)],
        ...(state.tracking && state.sidereal_zero_ms !== null
          ? [['Meridian', clock(meridianAt(state.ra_hours, state.sidereal_zero_ms, Date.now()))] as [string, ReactNode]]
          : []),
        ['Slewing', yes(state.slewing)],
        ['Parked', yes(state.parked)],
        ['At home', yes(state.at_home)],
        ...(state.fault ? [['Fault', attention(state.fault)] as [string, ReactNode]] : []),
      ];
    case 'camera': {
      const frame = state.last_frame;
      return [
        ...(state.model ? [['Model', state.model] as [string, ReactNode]] : []),
        ['Sensor', `${state.width} × ${state.height}`],
        [
          'Frame',
          frame ? (
            <Link to={`/image/${encodeURIComponent(id)}`}>
              #{frame.sequence}, {exposureTime(frame.exposure_seconds)}
            </Link>
          ) : (
            'None'
          ),
        ],
        ...(state.gain ? [['Gain', state.gain.value] as [string, ReactNode]] : []),
        ...(state.offset ? [['Offset', state.offset.value] as [string, ReactNode]] : []),
        ...(state.temperature_c !== null
          ? [['Temperature', `${state.temperature_c.toFixed(1)} °C`] as [string, ReactNode]]
          : []),
        ...(state.cooler ? [['Cooler', coolerText(state.cooler)] as [string, ReactNode]] : []),
        ...(frame ? [['Stars', starCount(state)] as [string, ReactNode]] : []),
      ];
    }
    case 'focuser':
      return [
        ['Position', `${state.position} of ${state.max_position}`],
        ['Temperature', state.temperature_c === null ? 'Unavailable' : `${state.temperature_c.toFixed(1)} °C`],
        ['Direction', state.last_direction ? words(state.last_direction) : 'Unknown'],
        ['Approach', state.approach ? words(state.approach) : 'None'],
        ...(state.uncompensated
          ? [['Backlash', attention('Uncompensated')] as [string, ReactNode]]
          : []),
      ];
    case 'switch':
      return [];
    case 'cover_calibrator':
      return [
        ['Cover', words(state.cover)],
        ['Lamp', words(state.lamp)],
        ['Brightness', state.brightness === null ? '—' : `${state.brightness} / ${state.max_brightness ?? '—'}`],
      ];
    case 'rotator':
      return [
        ['Mechanical', `${state.degrees.toFixed(2)}°`],
        ['Travel', `${state.travel.min_degrees}° – ${state.travel.max_degrees}°`],
        ['Moving', yes(state.moving)],
      ];
    case 'filter_wheel':
      return [
        ['Filter', state.current === null ? (state.moving ? 'Moving' : 'Unknown') : state.slots[state.current]],
        ['Slots', state.slots.length],
      ];
  }
}

export default function DeviceCard({ device, showSlew = true, showHome = true }: { device: DeviceSummary; showSlew?: boolean; showHome?: boolean }) {
  const { connection, running, held_by, state } = device;
  const Icon = ICONS.get(device.class) ?? Cpu;
  const name = deviceName(device);
  const simulated = name.startsWith('Simulated ');
  return (
    <article className={`card device-${device.class}`} aria-label={device.name}>
      <header>
        <Icon size={19} aria-hidden="true" />
        <h3>{simulated ? words(name.slice('Simulated '.length)) : name}</h3>
        <span className={`badge connection-${connection.state}`}>{words(connection.state)}</span>
      </header>
      <p className="muted">
        {state?.class === 'switch' ? state.name : device.id} · {simulated && device.backend !== 'simulator' && 'Simulated '}{words(device.backend)}
        {device.network === 'bridge' && <span className="attention"> · Remote bridge</span>}
        {device.network === 'direct' && ' · Network'}
      </p>
      {showHome && <HomeEvidence device={device} />}
      {held_by && !findingHome(device) && <p className="running">Busy · {held_by}</p>}
      {running && !findingHome(device) && (
        <p className="running" role="status">
          Running · {commandText(running)}
        </p>
      )}
      {'reason' in connection && <p className="attention">{connection.reason}</p>}
      {state && state.class !== 'switch' && (
        <dl>
          {fields(device.id, state).map(([name, value]) => (
            <div key={name} className={name === 'Model' || name === 'Fault' ? 'wide' : undefined}>
              <dt>{name}</dt>
              <dd>{value}</dd>
            </div>
          ))}
        </dl>
      )}
      <DeviceControls device={device} showSlew={showSlew} />
      <DeviceAccess devices={[device]} single />
    </article>
  );
}
