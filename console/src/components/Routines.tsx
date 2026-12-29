import { useEffect, useState } from 'react';
import { Link } from 'react-router-dom';
import { ArrowLeft, Plus } from 'lucide-react';
import { checkRoutines, getRoutines, saveRoutines } from '../api/client';
import type { Routine, RoutineBook, RoutineDuties, RoutineState } from '../api/types';
import { runEnded } from '../format';
import { useMayConfigure, useRig } from '../hooks/useRig';
import { useSend } from '../hooks/useSend';
import { planEnded } from '../plan';
import { mostEquipped } from '../rig';
import { hooks, results, stepText } from '../routines';
import { RoutineReport, RoutineStatus, RunOnce } from './RoutineProgress';
import RoutineSteps, { Boundaries } from './RoutineSteps';

function Duties({ value }: { value: RoutineDuties }) {
  return <dl className="routine-duties">
    <dt>AF</dt><dd>{value.autofocus}</dd>
    <dt>Dither</dt><dd>{value.dither}</dd>
    <dt>Cooling</dt><dd>{value.cooling}</dd>
    <dt>Flip</dt><dd>{value.flip}</dd>
    <dt>Shutdown</dt><dd>{value.shutdown}</dd>
  </dl>;
}

type Edit = { base: RoutineBook; index: number; list: Routine };

function Editor({ edit, close, stale, locked }: { edit: Edit; close: () => void; stale: boolean; locked: boolean }) {
  const { link } = useRig();
  const [list, set] = useState(edit.list);
  const [checked, show] = useState<RoutineState>();
  const [remove, confirm] = useState(false);
  const { send, sending, error } = useSend();
  const change = (input: Partial<Routine>) => {
    set({ ...list, ...input });
    confirm(false);
    show(undefined);
  };
  const preview = checked?.duties.find(d => d.camera === list.camera);
  const disabled = sending || stale || link !== 'live';
  function submit(action: 'save' | 'check' | 'delete') {
    const { base, index } = edit;
    const routines = base.routines.slice();
    const revised = { ...list, name: list.name.trim() };
    if (action === 'delete') routines.splice(index, 1);
    else if (index < 0) routines.push(revised);
    else routines[index] = revised;
    const book = { revision: base.revision, routines };
    show(undefined);
    void send(async () => {
      if (action === 'check') show(await checkRoutines(book));
      else {
        await saveRoutines(book);
        close();
      }
    });
  }
  return (
    <form className="panel controls routine-editor" aria-label="Edit routine" onSubmit={e => {
      e.preventDefault();
      const button = (e.nativeEvent as SubmitEvent).submitter;
      submit(button?.getAttribute('value') === 'save' ? 'save' : 'check');
    }}>
      <label>Name<input autoComplete="off" type="text" maxLength={64} required value={list.name} placeholder="Preflight"
        onChange={e => change({ name: e.target.value })} /></label>
      <Boundaries value={list.hooks} change={hooks => change({ hooks })} />
      <RoutineSteps list={list} change={steps => change({ steps })} />
      {preview && <div role="status"><strong>Ready</strong><Duties value={preview} /></div>}
      {stale && <p role="alert" className="command-error">Routines changed. Reopen this edit.</p>}
      {locked && <p className="muted">End the run to save.</p>}
      {error && <p role="alert" className="command-error">{error}</p>}
      <div className="row routine-save">
        <button type="submit" value="check" disabled={disabled}>Check</button>
        <button type="submit" className="primary" value="save" disabled={disabled || locked}>Save</button>
        <button type="button" disabled={sending} onClick={close}>Cancel</button>
        {edit.index >= 0 && !remove &&
          <button type="button" onClick={() => confirm(true)} disabled={disabled || locked}>Delete</button>}
      </div>
      {remove && <div className="row">
        <span>Delete {edit.list.name}?</span>
        <button type="button" className="abort-button" disabled={disabled || locked} onClick={() => submit('delete')}>Delete routine</button>
        <button type="button" onClick={() => confirm(false)}>Keep</button>
      </div>}
    </form>
  );
}

function Lists({ state, camera, locked, manual, start }: {
  state: RoutineState; camera: string; locked: boolean; manual: boolean; start: (index: number) => void;
}) {
  const configure = useMayConfigure();
  const lists = state.book.routines.map((r, i) => ({ ...r, i })).filter(r => r.camera === camera);
  return <section className="panel controls routine-library" aria-label="Saved routines">
    <div className="row">
      <h3>{lists.length ? 'Saved' : 'No routines'}</h3>
      {configure && <button className="primary" type="button" disabled={state.book.routines.length >= 32}
        onClick={() => start(-1)}><Plus size={16} aria-hidden="true" />New routine</button>}
    </div>
    {lists.map(r => (
      <div className="routine-item" key={r.name}>
        <details>
          <summary>{r.name}</summary>
          <ol>{r.steps.map((s, i) => <li key={i}>{stepText(s)}</li>)}</ol>
        </details>
        <p className="muted">{r.hooks.map(h => hooks[h]).join(' · ') || 'Manual only'}</p>
        <div className="row">
          <RunOnce book={state.book} name={r.name} disabled={!manual} />
          {configure && <button type="button" onClick={() => start(r.i)}>Edit</button>}
        </div>
      </div>
    ))}
    {locked && !manual && lists.length > 0 && <Link to={'/run/' + encodeURIComponent(camera)}>View run</Link>}
  </section>;
}

export default function Routines({ camera }: { camera: string | null }) {
  const rig = useRig();
  const { routines, triggers, devices, exposureRuns, director, journal } = rig;
  const configure = useMayConfigure();
  const [edit, begin] = useState<Edit>();
  const [chosen, select] = useState(camera);
  const [review, show] = useState<RoutineState>();
  const [error, warn] = useState('');
  const version = routines?.book.revision;
  useEffect(() => {
    let current = true;
    getRoutines().then(value => {
      if (current) { show(value); warn(''); }
    }, e => { if (current) warn(e.message); });
    return () => { current = false; };
  }, [version, triggers, rig.run]);
  if (!routines) return <p className="empty">{error || 'Routines unavailable'}</p>;
  const cameras = devices.filter(d => d.class === 'camera');
  const options = [...new Set([...cameras.map(d => d.id), ...routines.book.routines.map(r => r.camera),
    ...routines.interrupted.map(r => r.camera), ...routines.recent.map(r => r.camera)])];
  const id = edit?.list.camera ?? (chosen && options.includes(chosen) ? chosen : mostEquipped(cameras)?.id ?? options[0]);
  const { book } = routines;
  const owner = review?.book.revision === version && review?.duties.find(d => d.camera === id);
  const recent = routines.recent.filter(r => r.camera === id);
  const plan = director?.run;
  const running = exposureRuns.filter(r => !runEnded(r.stage));
  const locked = !!running.length || !!(plan && !planEnded(plan.stage)) || !!routines.active.length;
  const manual = running.every(r => r.stage.stage === 'paused') && (!plan || planEnded(plan.stage) || plan.stage.stage === 'paused')
    && !routines.active.length && !routines.interrupted.some(r => r.camera === id);
  return (
    <div className="workspace routines">
      <div className="row routine-heading">
        <Link className="tool-link" to="/plan"><ArrowLeft size={16} aria-hidden="true" />Plan</Link>
        <h2>Routines</h2>
        {id && <select aria-label="Routine camera" disabled={!!edit} value={id} onChange={e => select(e.target.value)}>
          {options.map(c => <option key={c} value={c}>{cameras.find(d => d.id === c)?.name ?? c + ' · Missing'}</option>)}
        </select>}
      </div>
      <RoutineStatus camera={id} />
      {error && <p className="command-error" role="alert">{error}</p>}
      {!id ? <Link to="/devices">Add camera</Link> : (
        <div className="routine-work">
          {edit && configure
            ? <Editor edit={edit} stale={edit.base.revision !== version} locked={locked} close={() => begin(undefined)} />
            : <Lists state={routines} camera={id} locked={locked} manual={manual} start={index => begin({
              index, base: book, list: book.routines[index] ?? { name: '', camera: id, hooks: [], steps: [{ op: 'snapshot' }] },
            })} />}
          <div className="routine-side">
            {owner && <section className="panel"><h3>Duty owners</h3><Duties value={owner} /></section>}
            {recent.length > 0 && <section className="panel controls" aria-label="Routine history">
              <h3>Recent</h3>
              {recent.map(run => {
                const entry = journal.find(e => e.record.kind === 'routine_progress' && e.record.run.id === run.id);
                return <details key={run.id}>
                  <summary>{run.name} · {results[run.stage.stage]}<span className="muted">{new Date(run.started_at_ms).toLocaleTimeString()}</span></summary>
                  <RoutineReport run={run} />
                  {entry && <Link to={'/journal?entry=' + entry.seq}>Journal #{entry.seq}</Link>}
                </details>;
              })}
            </section>}
          </div>
        </div>
      )}
    </div>
  );
}
