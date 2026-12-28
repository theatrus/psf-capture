import type { ReactNode } from 'react';
import { endExposures, pauseExposures, resumeExposures } from '../api/client';
import type { DeviceSummary, ExposureRun } from '../api/types';
import { centeringEnded, centeringStage, duration, guideEnded, guideStage, runEnded, runLeft, runStage, runTaken } from '../format';
import { useRig } from '../hooks/useRig';
import { useSend } from '../hooks/useSend';

export function RunControls({ run, children }: { run: ExposureRun; children?: ReactNode }) {
  const { sending, error, send } = useSend();
  const { camera } = run.request;
  const { stage } = run.stage;
  const actions: Partial<Record<ExposureRun['stage']['stage'], string>> = {
    paused: 'Resume',
    retrying: 'Retry',
    pausing: 'Cancel pause',
    ending: 'Cancel end',
  };
  const resume = actions[stage];
  const works = ['running', 'retrying', 'awaiting_flip'].includes(stage);
  return (
    <div className="controls run-actions">
      <div className="row">
        {resume && (
          <button
            type="button"
            className={stage === 'paused' ? 'primary' : undefined}
            disabled={sending}
            onClick={() => void send(() => resumeExposures(camera))}
          >
            {resume}
          </button>
        )}
        {works && (
          <button type="button" title="Pause after this frame" disabled={sending} onClick={() => void send(() => pauseExposures(camera))}>
            Pause
          </button>
        )}
        {stage !== 'ending' && (
          <button type="button" title="End after this frame" disabled={sending} onClick={() => void send(() => endExposures(camera))}>
            End run
          </button>
        )}
        {children}
      </div>
      {error && (
        <p className="command-error" role="alert">
          {error}
        </p>
      )}
    </div>
  );
}

export function RunProgress({ run, camera }: { run: ExposureRun; camera: DeviceSummary }) {
  const { centering, guiding } = useRig();
  const { request } = run;
  const { center_on: on, guide } = request;
  const ended = runEnded(run.stage);
  const total = request.rounds * request.steps.reduce((sum, s) => sum + s.count, 0);
  const { text, tone } = runStage(run.stage);
  const left = runLeft(run);
  // autofocus before a light, or whoever else has the camera
  const waits = run.stage.stage === 'running' && camera.held_by;
  const centres = waits && on && centering?.request.camera === camera.id && !centeringEnded(centering.stage);
  // between two lights, until the guiding is steady
  const steadies =
    run.stage.stage === 'running' &&
    !camera.running &&
    guide?.settings.camera === guiding?.request.settings.camera &&
    guiding &&
    guiding.stage.stage !== 'guiding' &&
    !guideEnded(guiding.stage);
  const status = centres ? centeringStage(centering.stage).text
    : waits ? `Waiting for ${camera.held_by}`
    : steadies ? guideStage(guiding.stage).text
    : text;
  return (
    <>
      <p className={`notice ${tone ? `notice-${tone}` : 'focus-stage'}`} role="status">
        {status}
      </p>
      <div className="run-progress">
        <progress aria-label="Frames taken" max={total} value={runTaken(run)} />
        <span>
          {runTaken(run)} of {total}
          {!ended && ` · ${duration(left.seconds)} exposure left`}
        </span>
      </div>
    </>
  );
}
