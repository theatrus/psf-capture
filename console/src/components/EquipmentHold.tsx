import { useEffect, useRef, useState } from 'react';
import StopButton from './StopButton';
import { Wrench, X } from 'lucide-react';
import { holdAutomation, releaseAutomation } from '../api/client';
import { useMayOperate, useRig } from '../hooks/useRig';
import { useSend } from '../hooks/useSend';
import { runEnded, runLeft, runStage } from '../format';
import { planEnded, planStage } from '../plan';

function useWork() {
  const { automationHold: hold, exposureRuns, devices, director, link } = useRig();
  const work = exposureRuns.filter(r => !runEnded(r.stage)).map(r => ({
    name: devices.find(d => d.id === r.request.camera)?.name ?? r.request.camera,
    state: runStage(r.stage).text,
    paused: r.stage.stage === 'paused',
    count: `${runLeft(r).frames} left`,
  }));
  const plan = director?.run;
  if (plan && !planEnded(plan.stage)) work.push({
    name: 'Guard plan',
    state: planStage(plan.stage).text,
    paused: plan.stage.stage === 'paused',
    count: `${plan.taken} saved`,
  });
  return { hold, work, pending: work.some(r => !r.paused), offline: link !== 'live' };
}

function HoldDialog({ close }: { close: () => void }) {
  const dialog = useRef<HTMLDialogElement>(null);
  const { hold, work, pending, offline } = useWork();
  const { sending, error, send } = useSend();
  useEffect(() => {
    const element = dialog.current!;
    if (element.showModal) element.showModal();
    else element.open = true;
    return () => element.close?.();
  }, []);
  const blocked = offline || sending;
  const apply = (request: () => Promise<unknown>) => {
    void send(async () => {
      await request();
      close();
    });
  };
  return (
    <dialog ref={dialog} className="hold-dialog" aria-label="Equipment hold" onCancel={close}>
      <div className="row hold-title">
        <button type="button" aria-label="Close hold" onClick={close}><X size={17} /></button>
        <h2>Equipment hold</h2>
        <StopButton />
      </div>
      <p>{hold ? pending ? 'Waiting for equipment…' : 'Held · Manual controls available'
        : 'Pause all runs and the Guard plan.'}</p>
      {work.length > 0 && <dl className="hold-work">{work.map((w, i) => (
        <div key={i}><dt>{w.name}</dt><dd>{w.state} · {w.count}</dd></div>
      ))}</dl>}
      <p className="muted">{hold ? 'Release, then resume each run.' : 'Stays on until released. Safety stays active.'}</p>
      <div className="row">
        {!hold && <button type="button" className="primary" disabled={blocked}
          onClick={() => apply(() => holdAutomation(false))}>{pending ? 'Finish frames' : 'Hold all'}</button>}
        {pending && !hold?.interrupt && <button type="button" disabled={blocked}
          onClick={() => apply(() => holdAutomation(true))}>Stop frames</button>}
        {hold && <button type="button" className="primary" disabled={blocked || pending}
          onClick={() => apply(() => releaseAutomation(hold.since_ms))}>Release</button>}
      </div>
      {error && <p className="command-error" role="alert">{error}</p>}
    </dialog>
  );
}

export default function EquipmentHold({ toolbar = false }: { toolbar?: boolean }) {
  const { hold, pending, offline } = useWork();
  const mayOperate = useMayOperate();
  const [open, show] = useState(false);
  if (!mayOperate) return hold ? <span className="attention">Equipment hold</span> : null;
  return (
    <>
      <button type="button" className={hold ? 'hold-active' : undefined} aria-haspopup="dialog"
        title="Equipment hold" disabled={offline} onClick={() => show(true)}>
        <Wrench size={15} aria-hidden="true" />{toolbar ? pending ? 'Hold details' : 'Release hold' : hold ? pending ? 'Holding…' : 'Held' : 'Hold all'}
      </button>
      {open && <HoldDialog close={() => show(false)} />}
    </>
  );
}
