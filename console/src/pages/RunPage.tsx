import { useState } from 'react';
import { Aperture, ArrowRight, Focus, Crosshair, Target } from 'lucide-react';
import { Link, useParams } from 'react-router-dom';
import type { DeviceSummary, ExposureRun } from '../api/types';
import AbortControl from '../components/AbortControl';
import CameraPicker from '../components/CameraPicker';
import CaptureSettings from '../components/CaptureSettings';
import ExposeControl from '../components/ExposeControl';
import ExposureClock from '../components/ExposureClock';
import FrameDetails from '../components/FrameDetails';
import FrameViewer from '../components/FrameViewer';
import RunFocus from '../components/RunFocus';
import { RunControls, RunProgress } from '../components/RunProgress';
import Sequence from '../components/Sequence';
import TestFrame from '../components/TestFrame';
import { focusEnded, runEnded, stepName } from '../format';
import { stepDraft, stepOf, useSavedDraft } from '../hooks/useRunDraft';
import { useMayConfigure, useMayOperate, useRig } from '../hooks/useRig';
import { planEnded } from '../plan';
import { cameraFor } from '../rig';
import { runState } from '../runState';
import { RunPart } from './PlanPage';

type Panel = 'sequence' | 'manual' | 'plan';

function FirstStep({ camera, run }: { camera: string; run?: ExposureRun }) {
  const draft = useSavedDraft(camera, run);
  const step = stepOf(draft?.steps[0] ?? stepDraft(0, run?.request.steps[0]));
  if (!(step.seconds > 0 && step.seconds <= 3600 && step.count > 0)) return 'Edit step';
  const center = draft?.center ?? !!run?.request.center_on;
  return `${center && step.image_type === 'light' ? 'Centre · ' : ''}#1 · ${stepName(step)}`;
}

function Manual({ camera, paused, busy }: { camera: DeviceSummary; paused: boolean; busy: boolean }) {
  const { devices } = useRig();
  const mayOperate = useMayOperate();
  const { state } = camera;
  const path = devices.filter((d) => camera.looks_through.includes(d.id));
  const mounted = path.some((d) => d.class === 'mount');
  const focus = path.some((d) => d.class === 'focuser');
  if (state?.class !== 'camera') return null;
  return (
    <div className="manual">
      {mayOperate && <ExposeControl camera={camera} test={paused} blocked={busy} />}
      <CaptureSettings camera={camera} state={state} locked={false} />
      {(mounted || focus) && (
        <div className="adjust-links">
          {mounted && <Link to="/mount"><Crosshair size={16} />Mount</Link>}
          {focus && <Link to="/focus"><Focus size={16} />Focus</Link>}
          {mounted && <Link to="/guiding"><Target size={16} />Guiding</Link>}
        </div>
      )}
    </div>
  );
}

function RunPanel({ camera, run, busy, panel, onSelect }: {
  camera: DeviceSummary;
  run?: ExposureRun;
  busy: boolean;
  panel: Panel;
  onSelect: (panel: Panel) => void;
}) {
  const { director, autofocus } = useRig();
  const focusing = autofocus?.request.camera === camera.id && !focusEnded(autofocus.stage);
  const mayOperate = useMayOperate();
  const active = run && !runEnded(run.stage);
  const paused = run?.stage.stage === 'paused';
  const plan = director?.camera === camera.id && director.link ? director : null;
  const planned = plan?.run && !planEnded(plan.run.stage);
  const [pausedPanel, setPausedPanel] = useState<Panel>('manual');
  const chosen = paused ? pausedPanel : panel;
  const setChosen = paused ? setPausedPanel : onSelect;
  const locked = active && !paused;
  const tab = planned ? 'plan' : locked || (chosen === 'plan' && !plan) ? 'sequence' : chosen;
  return (
    <aside className="run-sidebar panel" aria-label="Run tools">
      {!locked && !planned ? (
        <div role="group" className="run-tabs" aria-label="Run tools">
          <button type="button" aria-pressed={tab === 'sequence'} onClick={() => setChosen('sequence')}>Sequence</button>
          <button type="button" aria-pressed={tab === 'manual'} onClick={() => setChosen('manual')}>
            {mayOperate ? 'Manual' : 'Equipment'}
          </button>
          {plan && !active && (
            <button type="button" aria-pressed={tab === 'plan'} onClick={() => setChosen('plan')}>Plan</button>
          )}
        </div>
      ) : (
        <h2>{planned ? 'Plan' : 'Sequence'}</h2>
      )}
      {tab !== 'plan' && (active || tab === 'manual' || focusing) && (
        <RunFocus camera={camera} run={active ? run : undefined} busy={busy} />
      )}
      {tab === 'manual' && <Manual camera={camera} paused={paused} busy={busy} />}
      {tab === 'sequence' && <Sequence camera={camera} run={run} busy={busy} />}
      {tab === 'plan' && plan && (
        <>
          <RunPart director={plan} />
          <Link className="tool-link" to="/plan">View plan <ArrowRight size={16} /></Link>
        </>
      )}
      {(locked || planned) && camera.state?.class === 'camera' && (
        <CaptureSettings camera={camera} state={camera.state} locked />
      )}
    </aside>
  );
}

export default function RunPage({ initial = 'sequence' }: { initial?: Panel }) {
  const rig = useRig();
  const { devices, run: session, loaded, exposureRuns, director } = rig;
  const mayOperate = useMayOperate();
  const mayConfigure = useMayConfigure();
  const { camera: chosen } = useParams();
  const [showStars, setShowStars] = useState(true);
  const [panel, setPanel] = useState<Panel>(initial);
  const cameras = devices.filter((d) => d.class === 'camera');
  const planned = director?.run && !planEnded(director.run.stage) ? director.camera : null;
  const camera = cameraFor(cameras, exposureRuns, chosen ?? planned ?? undefined);
  if (!cameras.length) {
    return (
      <div className="empty empty-frame">
        <Aperture size={30} aria-hidden="true" />
        {loaded ? 'No camera' : 'Connecting…'}
        {loaded && <Link className="tool-link" to={mayConfigure ? '/setup' : '/devices'}>Set up</Link>}
      </div>
    );
  }
  const picker = <CameraPicker cameras={cameras} selected={camera} />;
  if (!camera) return <div className="panel">{picker}</div>;
  const run = exposureRuns.find((r) => r.request.camera === camera.id);
  const active = camera.id !== planned && run && !runEnded(run.stage);
  const paused = active && run.stage.stage === 'paused';
  const state = camera.state?.class === 'camera' ? camera.state : null;
  const frame = state?.last_frame;
  const focusing = rig.autofocus?.request.camera === camera.id && !focusEnded(rig.autofocus.stage);
  const busy = rig.link !== 'live' || focusing || !state || !!camera.running || !!camera.held_by || camera.connection.state !== 'connected' ||
    devices.some((d) => camera.looks_through.includes(d.id) && (
      (d.class !== 'mount' && (!!d.running || !!d.held_by)) ||
      (d.state?.class === 'focuser' && d.state.moving) ||
      (d.state?.class === 'filter_wheel' && d.state.moving) ||
      (d.state?.class === 'mount' && d.state.slewing)
    ));
  const { now, next, tone } = runState(rig, camera, run);
  const selected = panel === 'plan' && (director?.camera !== camera.id || !director.link) ? 'sequence' : panel;
  const ready = !mayOperate ? 'Waiting' : selected === 'manual' ? 'Expose' : selected === 'plan' ? 'Start plan'
    : <FirstStep camera={camera.id} run={run} />;
  const mode = paused ? 'paused' : active || camera.id === planned ? 'active' : 'idle';
  return (
    <div className="run-workspace" role="region" aria-label={active ? 'Active run' : 'Run'}>
      <div className="run-toolbar">
        {picker}
        <div className="run-now">
          <span>
            {paused && busy && now !== 'Paused' ? 'Now · Paused' : 'Now'}
            {rig.link === 'live' && camera.running?.command === 'expose' && camera.running.seconds >= 1 &&
              camera.running_since_ms !== undefined && !camera.held_by && (
                <ExposureClock key={camera.running_since_ms} start={camera.running_since_ms} seconds={camera.running.seconds} />
              )}
          </span>
          <strong className={tone ?? mode} role="status">{now}</strong>
        </div>
        <div className="run-next">
          <span>Next</span>
          <strong>{next ?? ready}</strong>
        </div>
        {mode === 'idle' && selected === 'sequence' && mayOperate && state && !focusing && (
          <TestFrame key={camera.id} camera={camera} blocked={busy} />
        )}
        {active && mayOperate && (
          <RunControls key={camera.id} run={run} busy={busy}>
            {!focusing && <AbortControl device={camera} />}
          </RunControls>
        )}
        {active && <RunProgress run={run} />}
      </div>
      <div className="run-preview">
        {frame && state ? (
          <>
            <FrameViewer
              key={camera.id}
              camera={camera.id}
              name={camera.name}
              run={session}
              frame={frame}
              analysis={state.last_analysis}
              showStars={showStars}
              onShowStars={setShowStars}
            />
            <FrameDetails frame={frame} analysis={state.last_analysis} solve={state.last_solve} />
          </>
        ) : (
          <div className="empty empty-frame viewfinder">
            <Aperture size={40} strokeWidth={1.5} aria-hidden="true" />
            {camera.running?.command === 'expose' ? 'Exposing…' : 'No frame'}
          </div>
        )}
      </div>
      <RunPanel
        key={`${camera.id} ${mode}`}
        camera={camera}
        run={run}
        busy={busy}
        panel={selected}
        onSelect={setPanel}
      />
    </div>
  );
}
