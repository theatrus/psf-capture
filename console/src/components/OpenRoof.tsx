import { useState } from 'react';
import RoofDecision from './RoofDecision';
import { checkRoof, openRoof } from '../api/client';
import type { RoofCheck, SafetySourceState } from '../api/types';
import { useRig } from '../hooks/useRig';
import { useSend } from '../hooks/useSend';
import { roofBlock } from '../roof';

function Request({ roof }: { roof: string }) {
  const [check, setCheck] = useState<RoofCheck | null>(null);
  const { sending, error, send } = useSend();
  const cancel = () => setCheck(null);
  return (
    <div className="roof-request">
      {check
        ? <RoofDecision check={check} sending={sending} cancel={cancel}
            submit={() => void send(async () => {
              try { await openRoof(check); } finally { cancel(); }
            })} />
        : <button type="button" disabled={sending}
            onClick={() => void send(async () => setCheck(await checkRoof(roof)))}>Open roof</button>}
      {error && <p className="command-error" role="alert">{error}</p>}
    </div>
  );
}

export default function OpenRoof({ source }: { source: SafetySourceState }) {
  const rig = useRig();
  if (rig.safety?.step === 'opening' || source.reading?.roof === 'open') return null;
  // Discard a pending decision when conditions change or the session drops.
  const wait = roofBlock(rig, source);
  return wait ? (
    <div className="row">
      <button type="button" disabled>Open roof</button>
      <span className="muted">{wait}</span>
    </div>
  ) : <Request key={rig.run} roof={source.name} />;
}
