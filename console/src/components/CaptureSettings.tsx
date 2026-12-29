import { useState } from 'react';
import type { CameraState, DeviceSummary } from '../api/types';
import { activeLoop, panelStatus } from '../rig';
import { useMayOperate, useRig } from '../hooks/useRig';
import Power from './Power';
import PanelControls from './PanelControls';
import DeviceControls, { CameraSettings } from './DeviceControls';

/** Optical path and rig-wide power. Reuse the controls on Devices. */
export default function CaptureSettings({ camera, state, locked }: {
  camera: DeviceSummary;
  state: CameraState;
  locked: boolean;
}) {
  const { cameraLoops, devices } = useRig();
  const previewing = camera.held_by === 'Preview' && !!activeLoop(cameraLoops, camera.id);
  const lockedByCamera = (part: DeviceSummary) => devices.some((d) =>
    d.class === 'camera' && d.looks_through.includes(part.id) && (d.running || d.held_by) &&
    !(d.id === camera.id && part.class === 'focuser' && previewing));
  const mayOperate = useMayOperate();
  const [expanded, setExpanded] = useState(!locked);
  const attached = devices.filter(
    (d) => camera.looks_through.includes(d.id) && (d.class === 'focuser' || d.class === 'filter_wheel' || d.class === 'rotator' || d.class === 'cover_calibrator'),
  );
  const power = devices.find(d => d.class === 'switch');
  const settings = state.gain || state.offset || state.cooler;
  if (!power && !settings && !attached.length && state.temperature_c === null) return null;
  const current = [
    state.gain && `Gain ${state.gain.value}`,
    state.offset && `Offset ${state.offset.value}`,
    state.temperature_c !== null && `${state.temperature_c.toFixed(1)} °C`,
  ].filter(Boolean);
  return (
    <details className="capture-settings" open={expanded} onToggle={(event) => setExpanded(event.currentTarget.open)}>
      <summary>Equipment</summary>
      {current.length > 0 && <p className="muted">{current.join(' · ')}</p>}
      {mayOperate && !locked && settings && <CameraSettings device={camera} state={state} />}
      {attached.map((device) => (
        <section key={device.id} aria-label={device.name} {...(device.class === 'cover_calibrator' && { className: 'optical-panel', tabIndex: -1 })}>
          <h3>
            {device.name}
            {device.state?.class === 'cover_calibrator' && ` · ${panelStatus(device.state)}`}
            {device.state?.class === 'rotator' && ` · ${device.state.degrees.toFixed(2)}°`}
            {device.state?.class === 'focuser' && ` · ${device.state.position}`}
            {device.state?.class === 'filter_wheel' && device.state.current !== null &&
              ` · ${device.state.slots[device.state.current]}`}
          </h3>
          {'reason' in device.connection && <p className="attention">{device.connection.reason}</p>}
          {device.held_by && <p className="running">Busy · {device.held_by}</p>}
          {device.class === 'cover_calibrator' ? mayOperate && <PanelControls device={device} locked={locked} /> : !locked && mayOperate && (
            <fieldset disabled={lockedByCamera(device)}>
              <DeviceControls device={device} />
            </fieldset>
          )}
        </section>
      ))}
      {power && <section aria-label={power.name}>
        <h3>{power.name}{power.backend === 'simulator' ? ' · Simulator' : power.state?.class === 'switch' && ' · ' + power.state.name}</h3>
        {'reason' in power.connection && <p className="attention">{power.connection.reason}</p>}
        <Power device={power} locked={locked} />
      </section>}
    </details>
  );
}
