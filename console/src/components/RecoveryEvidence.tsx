import { Link } from 'react-router-dom';
import { Check, ChevronRight, RefreshCw } from 'lucide-react';
import { checkRecovery, getRecovery, liveRig } from '../api/client';
import { words as title } from '../format';
import type { EquipmentMark, EquipmentReading, RecoveryReport, RecoveryTask, RigAction, WorkMark } from '../api/types';
import { useMayConfigure, useRecoveryHold, useRig } from '../hooks/useRig';
import { useSend } from '../hooks/useSend';
import { when } from '../recoveryTime';

const restartLabels = {
  same_boot: 'Capture restart',
  likely_reboot: 'Reboot likely',
  clock_mismatch: 'Clock mismatch',
};

const action: Record<RigAction, string> = {
  dome_follow: 'Dome follow', power: 'Power', cover: 'Cover', lamp: 'Lamp', rotate: 'Rotate', slew: 'Slew', abort: 'Stop',
  tracking: 'Tracking', park: 'Park', unpark: 'Unpark', find_home: 'Find home', set_home: 'Set home',
  confirm_position: 'Verify position', pulse_guide: 'Guide pulse', retry_save: 'Retry save', expose: 'Exposure',
  set_camera: 'Camera settings', cool: 'Cool', cooler_off: 'Cooler off', move_focuser: 'Focus',
  select_filter: 'Filter', open_roof: 'Open roof',
};

const words = (...bits: (string | undefined | null | false)[]) => bits.filter(Boolean).join(' · ');
const degrees = (value: number) => value.toFixed(2) + '°';

function values(r: EquipmentReading, operation?: RigAction | null) {
  switch (r.class) {
    case 'camera': return words(operation === 'expose' ? 'Exposing' : r.busy == null ? 'Check shutter' : r.busy ? 'Busy' : 'Idle',
      r.gain != null && 'Gain ' + r.gain, r.offset != null && 'Offset ' + r.offset,
      r.temperature_c != null && r.temperature_c.toFixed(1) + ' °C',
      r.target_c != null && 'Target ' + r.target_c + ' °C');
    case 'mount': return words(r.parked ? 'Parked' : r.slewing ? 'Moving' : r.tracking ? 'Tracking' : 'Stopped',
      'RA ' + r.ra_hours.toFixed(3) + 'h', 'Dec ' + degrees(r.dec_degrees), r.position_state);
    case 'focuser': return words(r.position + ' steps', r.moving && 'Moving');
    case 'filter_wheel': return words(r.filter ?? (r.slot == null ? 'Unknown filter' : 'Slot ' + (r.slot + 1)), r.moving && 'Moving');
    case 'rotator': return words(degrees(r.degrees), r.moving && 'Moving');
    case 'cover_calibrator': return words('Cover ' + r.cover, 'Lamp ' + r.lamp, r.brightness != null && String(r.brightness));
    case 'switch': return r.channels.map(c => c.name + ' ' + (c.enabled == null ? c.value ?? 'unknown' : c.enabled ? 'on' : 'off')).join(' · ');
  }
}

function Measured({ mark }: { mark?: EquipmentMark }) {
  if (!mark) return <span>—</span>;
  const reading = mark.reading;
  const model = reading && 'model' in reading ? reading.model : null;
  return <div className="recovery-reading">
    {model && <small>{model}</small>}
    <span>{!mark.connected ? 'Disconnected' : reading ? values(reading, mark.operation) : 'No reading'}</span>
    {mark.operation && <small>{words(action[mark.operation], mark.owner)} · {when(mark.since_ms)}</small>}
    <small>{mark.operation && 'Read · '}{when(mark.observed_ms)}</small>
  </div>;
}

function Shutter({ value }: { value?: RecoveryReport['shutters'][number] }) {
  const d = value?.dome;
  if (!value) return <span>—</span>;
  return <div className="recovery-reading">
    <span>Shutter {value.state ?? 'unknown'}</span>
    <small>{when(value.observed_ms)}</small>
    {d && <>
      <span>Dome · {d.phase}{d.moving && ' · Moving'}</span>
      <small>{when(d.observed_ms)}</small>
    </>}
  </div>;
}

function taskLabel(task: RecoveryTask) {
  switch (task.kind) {
    case 'autofocus': return 'Autofocus · From ' + task.start_position;
    case 'guiding': return 'Guiding';
    case 'centering': return 'Centering';
    case 'flip': return 'Flip rehearsal · ' + task.stage;
    case 'survey':
    case 'polar': {
      const title = task.kind === 'survey' ? 'Survey' : 'Polar alignment';
      const step = task.stage;
      return title + ' · ' + step.stage + ('point' in step ? ' #' + step.point : '');
    }
  }
}

function Work({ mark, number, total }: { mark?: WorkMark; number?: number; total?: number }) {
  if (!mark) return null;
  const frame = mark.frame;
  const pending = [mark.focus && 'AF', mark.action && title(mark.action)].filter(Boolean).join(' · ');
  const ordinal = number && total ? number + '/' + total : undefined;
  return <>
    {frame && <small>{[number ? 'Next' : 'Frame', ordinal, title(frame.image_type), frame.filter,
      frame.seconds == null ? 'Auto' : frame.seconds + ' s'].filter(Boolean).join(' · ')}</small>}
    {pending && <small>Queued · {pending}</small>}
  </>;
}

function Equipment({ report }: { report: RecoveryReport }) {
  const before = report.origin?.previous;
  const current = report.devices;
  const removed = before?.devices.filter(d => !current.some(c => c.current.id === d.id)) ?? [];
  if (report.phase === 'checking' && !current.length) return <span role="status">Reading equipment…</span>;
  if (report.phase === 'ready') return <p>Clean shutdown</p>;
  const changed = current.filter(c => c.blocked || c.notes.length ||
    report.origin?.interrupted.some(i => i.device === c.current.id) ||
    report.origin?.tasks?.some(t => t.device === c.current.id || t.camera === c.current.id));
  const same = current.filter(d => !changed.includes(d));
  const rows = (items: typeof current) => items.map(({ current: device, notes, blocked }) => (
    <div className="recovery-device" key={device.id}>
      <div>
        <Link to={'/devices?device=' + encodeURIComponent(device.id)}>{device.name}</Link>
        {notes.length > 0 && <strong className={blocked ? 'recovery-block' : 'attention'}>{notes.join(' · ')}</strong>}
      </div>
      <div><small>Previous</small><Measured mark={before?.devices.find(d => d.id === device.id)} /></div>
      <div><small>Checked</small><Measured mark={device} /></div>
    </div>
  ));
  return (
    <div className="recovery-readings">
      <div aria-hidden="true" className="recovery-columns"><span>Equipment</span><span>Previous</span><span>Checked</span></div>
      {rows(changed)}
      {same.length > 0 && <details className="matched-devices">
        <summary>{same.length} matched</summary>{rows(same)}
      </details>}
      {removed.map(d => <div className="recovery-device" key={d.id}>
        <Link to="/setup">{d.name}</Link>
        <div><small>Previous</small><Measured mark={d} /></div>
        <div><small>Checked</small><span>Removed</span></div>
      </div>)}
      {report.shutters.map(shutter => <div className="recovery-device" key={shutter.name}>
        <Link to="/safety">{shutter.name}</Link>
        <div><small>Previous</small><Shutter value={before?.shutters.find(s => s.name === shutter.name)} /></div>
        <div><small>Checked</small><Shutter value={shutter} /></div>
      </div>)}
    </div>
  );
}

export default function Evidence({ report }: { report: RecoveryReport }) {
  const { session, liveError, link, devices } = useRig();
  const mayDecide = useMayConfigure() && !liveRig() && !session?.live;
  const { sending, send, error } = useSend();
  const blocked = sending || link !== 'live' || !!liveError;
  const origin = report.origin;
  const previous = origin?.previous;
  const notes = useRecoveryHold() && !report.fault ? report.notes.slice(1) : report.notes;
  const name = (id: string) => devices.find(d => d.id === id)?.name ?? previous?.devices.find(d => d.id === id)?.name ?? id;
  const accept = async () => {
    const latest = await getRecovery();
    if (!latest.review || latest.session !== report.session || latest.checked_at_ms !== report.checked_at_ms) {
      throw Error('Check equipment again.');
    }
    return checkRecovery(latest.session, latest.review);
  };
  return (
    <div className="recovery-details">
      <div className="recovery-times">
        <span>Restarted · {when(report.started_ms)}</span>
        {report.restart && <strong title="Estimated from computer uptime">{restartLabels[report.restart]}</strong>}
        {report.checked_at_ms && <span>Checked · {when(report.checked_at_ms)}</span>}
        {origin && origin.restarts > 1 && <span>{origin.restarts} restarts</span>}
      </div>
      {notes.length > 0 && <strong className="attention">{notes.join(' · ')}</strong>}
      {report.plan && <div className="recovery-work">
        <span>Recovered plan · {report.plan.target ?? 'No target'} · {report.plan.saved} saved</span>
        <Work mark={report.plan.work} />
      </div>}
      {previous?.plan && (previous.plan.started_at_ms !== report.plan?.started_at_ms || previous.plan.work?.frame) && <div className="recovery-work">
        <span>Plan at checkpoint · {previous.plan.target ?? 'No target'} · {previous.plan.saved} saved</span>
        <Work mark={previous.plan.work} />
      </div>}
      {report.runs?.map(run => <Link key={run.camera} className="recovery-work" to={'/run/' + encodeURIComponent(run.camera)}>
        <span>{name(run.camera)} · {run.target && run.target + ' · '}{run.saved} saved {run.next_step && '· Step ' + run.next_step}</span>
        <Work mark={run.work} number={run.saved + 1} total={run.total} />
        {run.follow_until_ms != null && <small>Follow target · Positions until {new Date(run.follow_until_ms).toLocaleString()}</small>}
      </Link>)}
      {previous?.runs.filter(old => !report.runs?.some(r =>
        r.camera === old.camera && r.started_at_ms === old.started_at_ms
      )).map(r => <div className="recovery-work" key={r.camera}>
        <span>{name(r.camera)} at checkpoint · {r.target && r.target + ' · '}{r.saved} saved</span>
        <Work mark={r.work} />
      </div>)}
      {report.receipts.length > 1 && report.receipts.map(r => <Link key={r.camera} to={'/run' + (devices.some(d => d.id === r.camera) ? '/' + encodeURIComponent(r.camera) : '') + '?capture=' + r.issued}>
        {name(r.camera)} · Saved #{r.issued} · {when(r.at_ms)}
      </Link>)}
      {origin?.last_write && <Link className="recovery-event" to={'/journal?entry=' + origin.last_write.seq}>
        <strong>Last event · #{origin.last_write.seq}</strong>
        <small>{when(origin.last_write.at_ms)}</small>
        <ChevronRight size={18} aria-hidden="true" />
      </Link>}
      {origin?.last_write && origin.last_write.latest_ms > origin.last_write.at_ms &&
        <span className="attention">Latest time · {when(origin.last_write.latest_ms)}</span>}
      {origin?.interrupted_start && <Link className="recovery-event" to={'/journal?entry=' + origin.interrupted_start.seq}>
        <strong>Incomplete start · #{origin.interrupted_start.seq}</strong>
        <small>{when(origin.interrupted_start.at_ms)}</small>
        <ChevronRight size={18} aria-hidden="true" />
      </Link>}
      {origin?.tasks?.map(t => <Link className="recovery-event" key={t.seq} to={'/journal?entry=' + t.seq}>
        <strong>Interrupted · {taskLabel(t.task)}</strong>
        <small>{name(t.device)} · {name(t.camera)} · {when(t.at_ms)}</small>
        <ChevronRight size={18} aria-hidden="true" />
      </Link>)}
      {origin?.interrupted.map(i => <Link className="recovery-event" key={i.issued} to={'/journal?entry=' + i.issued}>
        <strong>Interrupted · {action[i.action]}</strong>
        <small>{name(i.device)} · {when(i.at_ms)}</small>
        <ChevronRight size={18} aria-hidden="true" />
      </Link>)}
      {report.actions.map(a => <span key={a.device}>
        {name(a.device)} · {a.problem ?? (a.action === 'lamp' ? 'Lamp off' : 'Stopped')} · {when(a.at_ms)}
      </span>)}
      <Equipment report={report} />
      {(report.phase === 'review' || report.phase === 'blocked') && (mayDecide ? (
        <div className="row recovery-choices">
          <button type="button" disabled={blocked} onClick={() => void send(() => checkRecovery(report.session))}>
            <RefreshCw size={15} aria-hidden="true" /> Recheck
          </button>
          {report.phase === 'review' && (
            <button type="button" className="primary" disabled={blocked} onClick={() => void send(accept)}>
              <Check size={15} aria-hidden="true" /> Use current
            </button>
          )}
          {report.shutters.length > 0 && <Link to="/safety">Safety</Link>}
          <Link to="/devices?view=check">Rig check</Link>
        </div>
      ) : <span>Review on the rig console</span>)}
      {report.phase === 'review' && mayDecide && <small>Paused runs stay paused.</small>}
      {error && <span role="alert" className="command-error">{error}</span>}
    </div>
  );
}
