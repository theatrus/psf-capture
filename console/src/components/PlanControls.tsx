import type { ReactNode } from 'react';
import { Pause, Play } from 'lucide-react';
import { pausePlan, resumePlan, stopPlan } from '../api/client';
import type { PlanRun } from '../api/types';
import EquipmentHold from './EquipmentHold';
import { panelBlock } from '../rig';
import { reserved } from '../reservations';
import { useRecoveryHold, useRig } from '../hooks/useRig';
import { useSend } from '../hooks/useSend';

export default function PlanControls({ run, busy = false, children, onPanel }: { run: PlanRun; busy?: boolean; onPanel?: () => void; children?: ReactNode }) {
  const recovering = useRecoveryHold();
  const { link, safety, automationHold, devices, director } = useRig();
  const taken = reserved(devices, director?.camera, director?.settings.guide?.settings.camera);
  const { sending, send, error } = useSend();
  const { stage } = run.stage;
  const panel = stage === 'paused' ? panelBlock(devices, director?.camera) : null;
  const blocked = sending || link !== 'live' || stage === 'stopping' || stage === 'finishing';
  return (
    <div className="controls run-actions">
      <div className="row">
        {stage === 'paused' && automationHold ? <EquipmentHold toolbar /> : stage === 'paused' ? (
          <button type="button" className="primary" disabled={blocked || recovering || taken || busy || !!panel || safety?.acting}
            onClick={() => void send(resumePlan)}>
            <Play size={16} /> Resume
          </button>
        ) : (
          <button type="button" className="primary" disabled={blocked || stage === 'pausing'}
            onClick={() => void send(pausePlan)}>
            <Pause size={16} /> {stage === 'pausing' ? 'Pausing' : 'Pause'}
          </button>
        )}
        <button type="button" disabled={blocked} title="Finish this frame and leave the mount in place"
          onClick={() => void send(stopPlan)}>Stop plan</button>
        {children}
      </div>
      {panel && <div className="panel-hint"><span className="attention" role="status">{panel}</span>{onPanel && <button type="button" onClick={onPanel}>Panel controls</button>}</div>}
      {error && <p className="command-error" role="alert">{error}</p>}
    </div>
  );
}
