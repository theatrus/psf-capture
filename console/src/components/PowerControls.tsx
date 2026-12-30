import { useEffect, useState } from 'react';
import { Link } from 'react-router-dom';
import type { DeviceSummary, PowerChannel } from '../api/types';
import { guideEnded, runEnded } from '../format';
import { useCommand } from '../hooks/useCommand';
import { useMayConfigure, useMayOperate, useRig } from '../hooks/useRig';
import { planEnded } from '../plan';
import { blocked } from '../reservations';
import { activeLoop } from '../rig';
import CommandError from './CommandError';
import '../styles/power.css';

function reading(c: PowerChannel) {
  if (c.enabled !== null) return c.enabled ? 'On' : 'Off';
  return c.value === null ? 'Unknown' : String(c.value);
}

function Outlets({ device, controls, disabled, send }: {
  device: DeviceSummary;
  controls: boolean;
  disabled: boolean;
  send: ReturnType<typeof useCommand>['send'];
}) {
  const [pending, ask] = useState<string | null>(null);
  useEffect(() => {
    if (!pending) return;
    const timeout = window.setTimeout(() => ask(null), 15000);
    return () => window.clearTimeout(timeout);
  }, [pending]);
  if (device.state?.class !== 'switch') return null;
  return (
    <>
      <ul className="power-list">
        {device.state.channels.map(c => {
          const { revision, id, name } = c;
          const label = '#' + id + ' ' + name;
          const next = c.enabled ? 'off' : 'on';
          const confirm = revision && revision === pending;
          const capability = !c.writable ? 'Sensor' : c.max - c.min !== c.step ? 'Variable' : revision ? 'Output' : 'Read only';
          return (
            <li key={id}>
              <div className="power-name">
                <strong>{label}</strong>
                <span className="muted">{capability} · {c.min}–{c.max}{c.step > 0 && c.step !== c.max - c.min && ' · Step ' + c.step}</span>
              </div>
              <span className="power-value">{reading(c)}</span>
              {controls && revision && c.enabled !== null && (
                <button type="button" aria-label={confirm ? 'Cancel ' + label : 'Turn ' + next + ' ' + label}
                  disabled={disabled} onClick={() => ask(confirm ? null : revision)}>
                  {confirm ? 'Cancel' : 'Turn ' + next}
                </button>
              )}
              {controls && confirm && <div className="power-confirm" role="group" aria-label={'Confirm ' + label}>
                <strong>Turn {next} {label}?</strong>
                <button type="button" className="abort-button" disabled={disabled}
                  onClick={() => {
                    ask(null);
                    void send({ command: 'power', id, name, enabled: !c.enabled, revision });
                  }}>Confirm {next}</button>
              </div>}
            </li>
          );
        })}
      </ul>
    </>
  );
}

export default function PowerControls({ device, locked }: { device: DeviceSummary; locked?: boolean }) {
  const { devices, director, exposureRuns, guiding, cameraLoops, link, safety, session } = useRig();
  const controls = useMayOperate() && !!session && !session.live;
  const configure = useMayConfigure() && !session?.live;
  const { busy, failure, send, checking } = useCommand(device);
  if (device.state?.class !== 'switch') return null;
  const active = exposureRuns.some(r => !runEnded(r.stage) && r.stage.stage !== 'paused')
    || (director?.run && !planEnded(director.run.stage) && director.run.stage.stage !== 'paused');
  const approved = device.state.channels.some(c => c.revision);
  const hint = link !== 'live' || device.connection.state !== 'connected' ? 'Check connection'
    : safety?.acting || safety?.trouble || safety?.verdict.is === 'unsafe' || safety?.verdict.is === 'settling' ? 'Check safety'
    : active ? 'Pause first'
    : guiding && !guideEnded(guiding.stage) ? 'Stop guiding'
    : activeLoop(cameraLoops) ? 'Stop loop'
    : devices.some(d => blocked(session, d.reservation)) ? 'Reserved'
    : checking || locked || busy || devices.some(d => d.running || d.held_by) ? 'Wait for equipment' : null;
  return (
    <div className="power-controls">
      <Outlets key={String(!!hint)} device={device} controls={controls} disabled={!!hint} send={send} />
      <CommandError failure={failure} />
      {controls && approved && hint && <p className="muted">{hint}</p>}
      {configure && !approved && <Link to="/setup?edit=power">Set outputs</Link>}
    </div>
  );
}
