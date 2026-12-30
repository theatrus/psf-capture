import { useState } from 'react';
import RoofDecision from './RoofDecision';
import type { DomeStatus, FollowCheck, SafetySourceState } from '../api/types';
import { changeFollow, checkFollow } from '../api/client';
import { useRig } from '../hooks/useRig';
import { useSend } from '../hooks/useSend';
import { occupied, roofBlock } from '../roof';

const label: Record<DomeStatus['phase'], string> = {
  checking: 'Checking', unsupported: 'Unsupported', unknown: 'No reading', off: 'Follow off',
  external: 'External follow', starting: 'Starting', following: 'Following', stopping: 'Stopping',
  interrupted: 'Review stop', unconfirmed: 'Stop unconfirmed',
};

function Start({ dome }: { dome: string }) {
  const [check, setCheck] = useState<FollowCheck | null>(null);
  const { sending, error, send } = useSend();
  return <>
    {check ? <RoofDecision check={check} sending={sending} cancel={() => setCheck(null)} submit={() =>
      void send(async () => {
        try { await changeFollow(dome, 'start', check.confirmation); } finally { setCheck(null); }
      })} /> : <button type="button" disabled={sending} onClick={() =>
      void send(async () => setCheck(await checkFollow(dome)))}>Follow dome</button>}
    {error && <span className="command-error" role="alert">{error}</span>}
  </>;
}

export default function Dome({ source, status, canManage }: {
  source: SafetySourceState; status: DomeStatus; canManage: boolean;
}) {
  const rig = useRig();
  const { sending, send, error } = useSend();
  const { phase, moving, problem } = status;
  const start = phase === 'off' && source.reading?.roof === 'open';
  const end = phase === 'following' || phase === 'starting';
  const clear = phase === 'interrupted' && moving === false && status.slaved === false;
  const wait = start ? roofBlock(rig, source, true) : occupied(rig);
  return (
    <section className="roof-request dome" aria-label="Dome follow">
      <div className="row">
        <strong role="status">{label[phase]}{moving && ' · Turning'}</strong>
        {canManage && start && (wait ? <button type="button" disabled>Follow dome</button>
          : <Start key={rig.run} dome={source.name} />)}
        {canManage && (end || clear) &&
          <button type="button" disabled={sending || !!wait}
            onClick={() => void send(() => changeFollow(source.name, clear ? 'clear' : 'end'))}>
            {clear ? 'Verify stop' : 'End follow'}
          </button>}
      </div>
      {problem && <span className="attention">{problem}</span>}
      {phase === 'unconfirmed' && <span>Stop following at the controller.</span>}
      {wait && canManage && (start || end || clear) && <span className="muted">{wait}</span>}
      {!canManage && (clear || end) && <span>Use the rig console</span>}
      {error && <span className="command-error" role="alert">{error}</span>}
    </section>
  );
}
