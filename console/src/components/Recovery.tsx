import { useState } from 'react';
import { Link } from 'react-router-dom';
import { Check, ChevronDown, CircleAlert, History, RefreshCw } from 'lucide-react';
import { checkRecovery, getRecovery, liveRig } from '../api/client';
import type { EquipmentMark, EquipmentReading, RecoveryReport, RigAction } from '../api/types';
import { useMayConfigure, useRecoveryHold, useRig } from '../hooks/useRig';
import { useSend } from '../hooks/useSend';

const action: Record<RigAction, string> = {
  dome_follow: 'Dome follow', power: 'Power', cover: 'Cover', lamp: 'Lamp', rotate: 'Rotate', slew: 'Slew', abort: 'Stop',
  tracking: 'Tracking', park: 'Park', unpark: 'Unpark', find_home: 'Find home', set_home: 'Set home',
  confirm_position: 'Verify position', pulse_guide: 'Guide pulse', retry_save: 'Retry save', expose: 'Exposure',
  set_camera: 'Camera settings', cool: 'Cool', cooler_off: 'Cooler off', move_focuser: 'Focus',
  select_filter: 'Filter', open_roof: 'Open roof',
};

const phaseTitle = {
  ready: 'Last session', checking: 'Checking rig', blocked: 'Recovery blocked',
  review: 'Review equipment', verified: 'Rig checked',
};

function when(ms?: number | null) {
  if (!ms || !Number.isFinite(new Date(ms).getTime())) return 'Unknown time';
  const date = new Date(ms);
  return <time dateTime={date.toISOString()} title={date.toLocaleString()}>{date.toLocaleString(undefined,
    { day: 'numeric', month: 'short', hour: '2-digit', minute: '2-digit', second: '2-digit' })}</time>;
}

function downtime(at: number, started: number) {
  if (!at || started < at) return 'Check time';
  const seconds = Math.round((started - at) / 1000);
  if (started - at < 1000) return '<1s';
  if (seconds < 60) return seconds + 's';
  if (seconds < 3600) return Math.floor(seconds / 60) + 'm';
  if (seconds < 86400) return Math.floor(seconds / 3600) + 'h ' + Math.floor(seconds / 60 % 60) + 'm';
  return Math.floor(seconds / 86400) + 'd';
}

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

function Equipment({ report }: { report: RecoveryReport }) {
  const before = report.origin?.previous;
  const current = report.devices;
  const removed = before?.devices.filter(d => !current.some(c => c.current.id === d.id)) ?? [];
  if (report.phase === 'checking' && !current.length) return <span role="status">Reading equipment…</span>;
  if (report.phase === 'ready') return <p>Clean shutdown</p>;
  const changed = current.filter(c => c.blocked || c.notes.length || report.origin?.interrupted.some(i => i.device === c.current.id));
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

function Evidence({ report }: { report: RecoveryReport }) {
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
        {report.checked_at_ms && <span>Checked · {when(report.checked_at_ms)}</span>}
        {origin && origin.restarts > 1 && <span>{origin.restarts} restarts</span>}
      </div>
      {notes.length > 0 && <strong className="attention">{notes.join(' · ')}</strong>}
      {previous?.plan && <span>Plan at checkpoint · {previous.plan.target ?? 'No target'} · {previous.plan.saved} saved</span>}
      {report.runs?.map(run => <Link key={run.camera} to={'/run/' + encodeURIComponent(run.camera)}>
        {name(run.camera)} · {run.saved} saved {run.next_step && '· Step ' + run.next_step}
      </Link>)}
      {previous?.runs.filter(old => !report.runs?.some(r =>
        r.camera === old.camera && r.started_at_ms === old.started_at_ms
      )).map(r => <span key={r.camera}>{name(r.camera)} at checkpoint · {r.saved} saved</span>)}
      {report.receipts.length > 1 && report.receipts.map(r => <Link key={r.camera} to={'/run' + (devices.some(d => d.id === r.camera) ? '/' + encodeURIComponent(r.camera) : '') + '?capture=' + r.issued}>
        {name(r.camera)} · Saved #{r.issued} · {when(r.at_ms)}
      </Link>)}
      {origin?.interrupted.map(i => <Link key={i.issued} to={'/journal?entry=' + i.issued}>
        Interrupted · {action[i.action]} · {name(i.device)} · {when(i.at_ms)}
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

function Restart({ report }: { report: RecoveryReport }) {
  const [open, setOpen] = useState(false);
  const origin = report.origin;
  const prior = origin?.previous;
  const held = useRecoveryHold();
  const last = report.receipts.reduce<(typeof report.receipts)[number] | undefined>(
    (best, r) => !best || r.at_ms > best.at_ms ? r : best, undefined);
  const Icon = held || report.fault ? CircleAlert : History;
  const caption = report.fault ? 'Checkpoint failed' : report.accepted ? 'Equipment accepted' : phaseTitle[report.phase];
  const { safety, link } = useRig();
  // Keep the checked readings as evidence. Once a stop has been verified
  // in Safety, direct the operator to the next step in Run.
  const stopped = report.phase === 'blocked' && report.notes.length === 1 && link === 'live'
    && report.shutters.find(s => s.dome && ['unconfirmed', 'interrupted'].includes(s.dome.phase)
      && safety?.sources.some(w => w.name === s.name && w.dome?.phase === 'off' && w.dome.moving === false));
  const reason = report.fault ?? (stopped ? 'Recheck ' + stopped.name : report.notes[0])
    ?? report.devices.find(d => d.notes.length)?.notes[0];
  return (
    <section aria-label="Restart" className={'recovery ' + (held || report.fault ? 'recovery-hold' : '')}>
      <div className="recovery-strip">
        <strong role="status"><Icon size={17} aria-hidden="true" /> {caption}</strong>
        {(held || report.fault) && reason && <span className="recovery-reason">{reason}</span>}
        {prior && <span>Last seen · {when(prior.at_ms)}{prior.at_ms > 0 && report.started_ms >= prior.at_ms ? ' · ' + downtime(prior.at_ms, report.started_ms) + ' gap' : ''}</span>}
        {last && <Link to={'/run?capture=' + last.issued}>Last frame</Link>}
        <button type="button" aria-expanded={open} onClick={() => setOpen(!open)}>
          {open ? 'Collapse' : held ? 'Review' : 'Details'} <ChevronDown size={15} aria-hidden="true" />
        </button>
      </div>
      {open && <Evidence report={report} />}
    </section>
  );
}

export default function Recovery({ page }: { page: string }) {
  const { recovery } = useRig();
  const held = useRecoveryHold();
  if (!recovery) return null;
  const journal = page === 'journal';
  const run = ['run', 'runs', 'image'].includes(page);
  if ((run || journal) && (recovery.fault || recovery.phase !== 'ready' || (journal && recovery.origin))) {
    return <Restart key={recovery.session + (held ? '-held' : '-resolved')} report={recovery} />;
  }
  if (!held && !recovery.fault) return null;
  return <Link className="recovery-back" to="/run"><CircleAlert size={16} aria-hidden="true" />
    {recovery.fault ? 'Checkpoint failed' : phaseTitle[recovery.phase]} · Run
  </Link>;
}
