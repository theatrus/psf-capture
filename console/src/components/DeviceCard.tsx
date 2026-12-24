import type { ReactNode } from 'react';
import { Link } from 'react-router-dom';
import type { CameraState, Cooler, DeviceState, DeviceSummary } from '../api/types';
import { commandText, dms, hms, meridianAt, words } from '../format';
import DeviceControls from './DeviceControls';

const clock = (at: number) => new Date(at).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' });
const yes = (value: boolean) => (value ? 'Yes' : 'No');
const attention = (text: string) => <span className="attention">{text}</span>;

function coolerText({ target_c, power_percent }: Cooler): string {
  if (target_c === null) return 'Off';
  const power = power_percent === null ? '' : `, at ${power_percent} %`;
  return `To ${target_c} °C${power}`;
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
          ? [['On the meridian', clock(meridianAt(state.ra_hours, state.sidereal_zero_ms, Date.now()))] as [string, ReactNode]]
          : []),
        ['Slewing', yes(state.slewing)],
        ['Parked', yes(state.parked)],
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
              #{frame.sequence}, {frame.exposure_seconds} s
            </Link>
          ) : (
            'None yet'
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
        ['Temperature', state.temperature_c === null ? 'Not reported' : `${state.temperature_c.toFixed(1)} °C`],
        ['Last direction', state.last_direction ? words(state.last_direction) : 'Unknown'],
        ...(state.uncompensated
          ? [['Backlash', attention('Not taken up on the last move')] as [string, ReactNode]]
          : []),
      ];
    case 'filter_wheel':
      return [
        ['Filter', state.current === null ? (state.moving ? 'Moving' : 'Unknown') : state.slots[state.current]],
      ];
  }
}

export default function DeviceCard({ device }: { device: DeviceSummary }) {
  const { connection, running, held_by, state } = device;
  return (
    <article className="card" aria-label={device.name}>
      <header>
        <h2>{device.name}</h2>
        <span className={`badge connection-${connection.state}`}>{words(connection.state)}</span>
      </header>
      <p className="muted">
        {device.id} · {words(device.class)} · {words(device.backend)}
      </p>
      {held_by && <p className="running">In use by {held_by}</p>}
      {running && (
        <p className="running" role="status">
          Running: {commandText(running)}
        </p>
      )}
      {'reason' in connection && <p className="attention">{connection.reason}</p>}
      {state && (
        <dl>
          {fields(device.id, state).map(([name, value]) => (
            <div key={name}>
              <dt>{name}</dt>
              <dd>{value}</dd>
            </div>
          ))}
        </dl>
      )}
      <DeviceControls device={device} />
    </article>
  );
}
