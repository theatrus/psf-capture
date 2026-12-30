import { useState } from 'react';
import { Link } from 'react-router-dom';
import { Play } from 'lucide-react';
import { cancelRoutine, reviewRoutine, runRoutine } from '../api/client';
import type { RoutineBook, RoutineRun } from '../api/types';
import { Remaining } from './TimedControl';
import { actorName } from '../format';
import { useMayOperate, useRecoveryHold, useRig } from '../hooks/useRig';
import { useSend } from '../hooks/useSend';
import { hooks, results, stepText } from '../routines';

export function RoutineReport({ run }: { run: RoutineRun }) {
  const current = run.results.length;
  const running = run.stage.stage === 'running' || run.stage.stage === 'cancelling';
  return (
    <div className="routine-report">
      <p>{run.hook ? hooks[run.hook] : 'Manual'} · {actorName(run.actor)}{!running && ' · ' + run.elapsed_ms + ' ms'}</p>
      <ol>{run.steps.map((step, i) => (
        <li key={i} aria-current={running && i === current ? 'step' : undefined}>
          <strong>{stepText(step)}</strong>
          {run.results[i] ? (
            <span>{run.results[i].result === stepText(step) ? '' : run.results[i].result + ' · '}{run.results[i].elapsed_ms} ms</span>
          ) : i === current && running && step.op === 'wait' ? <Remaining hold={{
            since_ms: run.started_at_ms + run.elapsed_ms,
            until_ms: run.started_at_ms + run.elapsed_ms + step.seconds * 1000,
          }} /> : <span>{i === current ? running ? 'Now' : results[run.stage.stage] : running ? 'Next' : 'Skipped'}</span>}
        </li>
      ))}</ol>
      {'reason' in run.stage && <p className="command-error">{run.stage.reason}</p>}
      {run.acknowledged_by && <p>Reviewed · {actorName(run.acknowledged_by)}</p>}
    </div>
  );
}

export function RoutineAction({ run }: { run: RoutineRun }) {
  const { link } = useRig();
  const { send, sending, error } = useSend();
  if (run.stage.stage === 'interrupted') {
    return <button type="button" onClick={() => {
      const report = document.getElementById('routine-' + run.id);
      report?.focus({ preventScroll: true });
      report?.scrollIntoView({ block: 'center' });
    }}>Review</button>;
  }
  const cancelling = run.stage.stage === 'cancelling';
  return <>
    <button type="button" className="abort-button" disabled={sending || link !== 'live' || cancelling}
      onClick={() => void send(() => cancelRoutine(run.id))}>{cancelling ? 'Cancelling' : 'Cancel routine'}</button>
    {error && <p className="command-error" role="alert">{error}</p>}
  </>;
}

function Intervention({ run, toolbar }: { run: RoutineRun; toolbar?: boolean }) {
  const { link } = useRig();
  const can = useMayOperate();
  const { send, sending, error } = useSend();
  const review = run.stage.stage === 'interrupted';
  const cancelling = run.stage.stage === 'cancelling';
  return (
    <section className="routine-live" aria-label={run.name} id={`routine-${run.id}`} tabIndex={-1}>
      <div className="row">
        <strong>{run.name}</strong>
        <span>{review ? 'Interrupted' : `${Math.min(run.results.length + 1, run.steps.length)} / ${run.steps.length}`}</span>
        {can && (review || !toolbar) && <button type="button" disabled={sending || link !== 'live' || cancelling}
          onClick={() => void send(() => review ? reviewRoutine(run.id) : cancelRoutine(run.id))}>
          {review ? 'Reviewed' : cancelling ? 'Cancelling' : 'Cancel'}
        </button>}
      </div>
      <RoutineReport run={run} />
      {error && <p role="alert" className="command-error">{error}</p>}
    </section>
  );
}

export function RoutineStatus({ camera, toolbar }: { camera?: string; toolbar?: boolean }) {
  const { routines } = useRig();
  if (!routines) return null;
  return [...routines.active, ...routines.interrupted].filter(run => !camera || camera === run.camera)
    .map(run => <Intervention key={run.id} run={run} toolbar={toolbar} />);
}

export function RunOnce({ book, name, disabled }: { book: RoutineBook; name: string; disabled?: boolean }) {
  const can = useMayOperate();
  const { link } = useRig();
  const held = useRecoveryHold();
  const { send, sending, error } = useSend();
  if (!can) return null;
  return <>
    <button type="button" disabled={link !== 'live' || sending || disabled || !name || held}
      onClick={() => void send(() => runRoutine({ name, revision: book.revision }))}>
      <Play size={15} aria-hidden="true" />Run once
    </button>
    {error && <p role="alert" className="command-error">{error}</p>}
  </>;
}

export function ManualRoutine({ camera, busy }: { camera: string; busy: boolean }) {
  const { routines } = useRig();
  const [choice, set] = useState('');
  const can = useMayOperate();
  if (!routines || !can) return null;
  const lists = routines.book.routines.filter(r => r.camera === camera);
  const selected = lists.find(r => r.name === choice) ?? lists[0];
  const last = routines.recent.find(r => r.camera === camera && !r.hook);
  const review = routines.interrupted.some(r => r.camera === camera);
  const active = routines.active.some(r => r.camera === camera);
  return (
    <section className="manual-routine" aria-label="Manual routine">
      <Link className="tool-link" to={'/plan?view=routines&camera=' + encodeURIComponent(camera)}>Routines</Link>
      {selected && !active && !review && (
        <>
          <div className="row">
            <select aria-label="Routine" value={selected.name} onChange={e => set(e.target.value)}>
              {lists.map(r => <option key={r.name}>{r.name}</option>)}
            </select>
            <RunOnce book={routines.book} name={selected.name} disabled={busy} />
          </div>
          <details>
            <summary>{selected.steps.length === 1 ? '1 step' : selected.steps.length + ' steps'}</summary>
            <ol>{selected.steps.map((s, i) => <li key={i}>{stepText(s)}</li>)}</ol>
          </details>
        </>
      )}
      {last && !active && <details>
        <summary>{last.name} · {results[last.stage.stage]} · {new Date(last.started_at_ms).toLocaleTimeString()}</summary>
        <RoutineReport run={last} />
      </details>}
    </section>
  );
}
