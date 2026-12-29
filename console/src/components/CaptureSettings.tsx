import { useState } from 'react';
import type { CameraState, DeviceSummary } from '../api/types';
import { activeLoop, panelStatus } from '../rig';
import { useMayOperate, useRig } from '../hooks/useRig';
import PanelControls from './PanelControls';
import DeviceControls, { CameraSettings } from './DeviceControls';

/** Only show hardware in this camera’s optical path. The same command
 * components handle busy devices and errors here and on Devices. */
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
  const settings = state.gain || state.offset || state.cooler;
  if (!settings && !attached.length && state.temperature_c === null) return null;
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
    </details>
  );
}
