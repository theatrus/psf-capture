import { lazy, Suspense, useState } from 'react';
import { Link } from 'react-router-dom';
import { ChevronDown, CircleAlert, History } from 'lucide-react';
import type { RecoveryReport } from '../api/types';
import { useMayConfigure, useRecoveryHold, useRig } from '../hooks/useRig';
import { when } from '../recoveryTime';

// The strip must arrive with Run. Loading it later can move a button
// between pointer down and up on a freshly restored frame.
const Evidence = lazy(() => import('./RecoveryEvidence'));

const phaseTitle = {
  ready: 'Last session', checking: 'Checking rig', blocked: 'Recovery blocked',
  review: 'Review equipment', verified: 'Rig checked',
};

function downtime(at: number, started: number) {
  if (!at || started < at) return 'Check time';
  const seconds = Math.round((started - at) / 1000);
  if (started - at < 1000) return '<1s';
  if (seconds < 60) return seconds + 's';
  if (seconds < 3600) return Math.floor(seconds / 60) + 'm';
  if (seconds < 86400) return Math.floor(seconds / 3600) + 'h ' + Math.floor(seconds / 60 % 60) + 'm';
  return Math.floor(seconds / 86400) + 'd';
}

function Restart({ report }: { report: RecoveryReport }) {
  const [open, setOpen] = useState(false);
  const origin = report.origin;
  const configure = useMayConfigure();
  const copy = report.interrupted_copy;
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
        <div className="recovery-summary">
          <strong role="status"><Icon size={17} aria-hidden="true" /> {caption}</strong>
          {(held || report.fault) && reason && <span className="recovery-reason">{reason}</span>}
        </div>
        {prior && <span className="recovery-seen">Last seen · {when(prior.at_ms)}{report.restart !== 'clock_mismatch' && prior.at_ms > 0 && report.started_ms >= prior.at_ms ? ' · ' + downtime(prior.at_ms, report.started_ms) + '\u00a0gap' : ''}</span>}
        {last && <Link to={'/run?capture=' + last.issued}>Last frame</Link>}
        <button type="button" aria-expanded={open} onClick={() => setOpen(!open)}>
          {open ? 'Collapse' : held ? 'Review' : 'Details'} <ChevronDown size={15} aria-hidden="true" />
        </button>
      </div>
      {copy && <div className="copy-alert">
        <span>Interrupted removal · #{copy.issued} · {when(copy.at_ms)}</span>
        {configure && <Link to="/plan?view=copies">Check copy</Link>}
      </div>}
      {open && <Suspense fallback={<div role="status">Loading…</div>}><Evidence report={report} /></Suspense>}
    </section>
  );
}

export default function Recovery({ page }: { page: string }) {
  const { recovery } = useRig();
  const held = useRecoveryHold();
  if (!recovery) return null;
  const journal = page === 'journal';
  const run = ['run', 'runs', 'image'].includes(page);
  if ((run || journal) && (recovery.interrupted_copy || recovery.fault || recovery.phase !== 'ready' || (journal && recovery.origin))) {
    return <Restart key={recovery.session + (held ? '-held' : '-resolved')} report={recovery} />;
  }
  if (!held && !recovery.fault) return null;
  return <Link className="recovery-back" to="/run"><CircleAlert size={16} aria-hidden="true" />
    {recovery.fault ? 'Checkpoint failed' : phaseTitle[recovery.phase]} · Run
  </Link>;
}
