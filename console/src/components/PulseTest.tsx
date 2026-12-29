import { useState } from 'react';
import { ArrowDown, ArrowLeft, ArrowRight, ArrowUp } from 'lucide-react';
import { sendCommand } from '../api/client';
import type { DeviceSummary, GuideDirection } from '../api/types';
import { runEnded, words } from '../format';
import { useRig } from '../hooks/useRig';
import { useSend } from '../hooks/useSend';
import { deviceName } from '../rig';
import { planEnded } from '../plan';

const arrows = { north: ArrowUp, south: ArrowDown, east: ArrowRight, west: ArrowLeft };

export default function PulseTest({ mount }: { mount: DeviceSummary }) {
  const { director, exposureRuns, safety, link, devices } = useRig();
  const [duration, setDuration] = useState('200');
  const [last, setLast] = useState('');
  const { sending, send, error } = useSend();
  const ms = Number(duration);
  const plan = director?.run;
  const s = mount.state?.class === 'mount' ? mount.state : null;
  const inUse = devices.some(d => d.class === 'camera' && d.looks_through.includes(mount.id) &&
    d.held_by !== 'Preview' && (!!d.running || !!d.held_by));
  const reason = link !== 'live' || mount.connection.state !== 'connected' || !s ? 'Connect mount'
    : !s.can_guide ? 'No pulse guiding'
    : safety?.acting || safety?.verdict.is === 'unsafe' ? 'Check safety'
    : plan && !planEnded(plan.stage) && plan.stage.stage !== 'paused' ? 'Pause plan'
    : exposureRuns.some(r => !runEnded(r.stage) && r.stage.stage !== 'paused') ? 'Pause run'
    : s.position_state === 'unknown' ? 'Check position'
    : s.parked ? 'Unpark mount' : s.slewing ? 'Slewing' : !s.tracking ? 'Start tracking'
    : !Number.isInteger(ms) || ms < 1 || ms > 3000 ? 'Use 1–3,000 ms'
    : mount.held_by || mount.running || inUse ? 'Equipment busy' : '';
  const pulse = (direction: GuideDirection) => {
    if (reason || sending) return;
    setLast('');
    void send(async () => {
      await sendCommand(mount.id, { command: 'pulse_guide', direction, milliseconds: ms });
      setLast(`${words(direction)} · ${ms} ms`);
    });
  };
  return (
    <section className="panel controls pulse-test" aria-label="Pulse test">
      <div className="star-title"><h3>Pulse test</h3><span title={mount.name}>{deviceName(mount)}</span></div>
      <div className="pulse-pad">
        <label>Time (ms)
          <input type="number" min={1} max={3000} inputMode="numeric" value={duration}
            onChange={e => setDuration(e.target.value)} />
        </label>
        {(['north', 'west', 'east', 'south'] as const).map(direction => {
          const Arrow = arrows[direction];
          return <button type="button" className={direction} key={direction}
            disabled={!!reason || sending} onClick={() => pulse(direction)}>
            <Arrow size={15} aria-hidden="true" /> {words(direction)}
          </button>;
        })}
      </div>
      {error ? <p className="command-error" role="alert">{error}</p> :
        <p className="muted" role="status">{sending ? 'Pulsing…' : reason || last || 'One pulse per tap'}</p>}
    </section>
  );
}
