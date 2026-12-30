import type { ReactNode } from 'react';
import { Pause, Play, StepForward } from 'lucide-react';
import { endExposures, pauseExposures, resumeExposures, stepExposure } from '../api/client';
import type { ExposureRun } from '../api/types';
import { panelBlock } from '../rig';
import { duration, nextStep, runEnded, runLeft, runStage, runTaken } from '../format';
import EquipmentHold from './EquipmentHold';
import { reserved } from '../reservations';
import { useRecoveryHold, useRig } from '../hooks/useRig';
import { useSend } from '../hooks/useSend';
import { hasFailedSave } from '../runState';

export function RunControls({ run, busy, children, onPanel }: { run: ExposureRun; busy: boolean; onPanel: () => void; children?: ReactNode }) {
  const { sending, error, send } = useSend();
  const { devices, automationHold } = useRig();
  const held = !!automationHold;
  const recovering = useRecoveryHold();
  const taken = reserved(devices, run.request.camera, run.request.guide?.settings.camera);
  const { camera } = run.request;
  const { stage } = run.stage;
  const next = stage === 'paused' ? nextStep(run) : null;
  const panel = next === null ? null : panelBlock(devices, camera, run.request.steps[next]);
  const retrySave = hasFailedSave(run, devices.find(d => d.id === camera));
  const actions: Partial<Record<ExposureRun['stage']['stage'], string>> = {
    paused: 'Resume',
    retrying: retrySave ? 'Retry save' : 'Retry',
    pausing: 'Cancel pause',
    ending: 'Cancel end',
  };
  const resume = actions[stage];
  const works = ['running', 'cooling', 'retrying', 'awaiting_flip', 'finding_flat', 'dithering'].includes(stage);
  return (
    <div className="controls run-actions">
      <div className="row">
        {held && stage === 'paused' && <EquipmentHold toolbar />}
        {resume && !(stage === 'paused' && held) && (
          <button
            type="button"
            className={stage === 'paused' && !retrySave ? 'primary' : undefined}
            disabled={sending || recovering || held || taken || !!panel || (stage === 'paused' && busy)}
            onClick={() => void send(() => resumeExposures(camera))}
          >
            {stage === 'paused' && <Play size={16} aria-hidden="true" />}{resume}
          </button>
        )}
        {stage === 'paused' && !held && (
          <button
            type="button"
            title="Take one frame and pause"
            disabled={sending || recovering || taken || busy || !!panel}
            onClick={() => void send(() => stepExposure(camera))}
          >
            <StepForward size={16} aria-hidden="true" /> Step
          </button>
        )}
        {works && (
          <button type="button" className="primary" title="Pause after this frame" disabled={sending} onClick={() => void send(() => pauseExposures(camera))}>
            <Pause size={16} aria-hidden="true" /> Pause
          </button>
        )}
        {stage !== 'ending' && (
          <button type="button" title="End after this frame" disabled={sending} onClick={() => void send(() => endExposures(camera))}>
            End run
          </button>
        )}
        {children}
      </div>
      {panel && <div className="panel-hint"><span className="attention" role="status">{panel}</span><button type="button" onClick={onPanel}>Panel controls</button></div>}
      {error && (
        <p className="command-error" role="alert">
          {error}
        </p>
      )}
    </div>
  );
}

export function RunProgress({ run, elapsed = 0 }: { run: ExposureRun; elapsed?: number }) {
  const { request } = run;
  const ended = runEnded(run.stage);
  const total = request.rounds * request.steps.reduce((sum, s) => sum + s.count, 0);
  const { text, tone } = runStage(run.stage);
  const remaining = runLeft(run).seconds - elapsed;
  return (
    <>
      {ended && <p className={tone === 'good' ? 'complete' : 'muted'} role="status">{text}</p>}
      <div className="run-progress">
        <progress aria-label="Frames taken" max={total} value={runTaken(run)} />
        <span>
          {runTaken(run)} of {total}
          {!ended && !run.deadline && !request.steps.some(s => s.auto_flat) && run.stage.stage !== 'ending' && remaining > 0 && ` · ${duration(remaining)} exposure left`}
          {!ended && run.deadline && ` · ${run.deadline.reason} · ${new Date(run.deadline.at_ms).toLocaleString()}`}
          {!ended && !run.deadline && request.limits?.min_altitude_degrees != null &&
            ` · Min ${request.limits.min_altitude_degrees}°`}
        </span>
      </div>
    </>
  );
}
