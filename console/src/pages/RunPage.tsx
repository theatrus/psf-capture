import { useImperativeHandle, useRef, useState, type ReactNode, type Ref } from 'react';
import { Aperture, ArrowRight, Focus, Crosshair, Target } from 'lucide-react';
import { Link, useParams } from 'react-router-dom';
import type { DeviceSummary, ExposureRun } from '../api/types';
import AbortControl from '../components/AbortControl';
import CameraPicker from '../components/CameraPicker';
import CaptureSettings from '../components/CaptureSettings';
import DeviceAccess, { ReservationLink } from '../components/DeviceAccess';
import { equipment } from '../reservations';
import ExposeControl from '../components/ExposeControl';
import FrameDetails from '../components/FrameDetails';
import FrameReview, { LastSaved } from '../components/FrameReview';
import FrameViewer from '../components/FrameViewer';
import RetrySave from '../components/RetrySave';
import LoopControls from '../components/LoopControls';
import PlanControls from '../components/PlanControls';
import RunFocus from '../components/RunFocus';
import { nextNight } from '../plan';
import { positionIssue } from '../format';
import { mountFault } from '../home';
import NightlyStarts from '../components/NightlyStarts';
import RunRules from '../components/RunRules';
import RunActions, { PlanActions } from '../components/RunActions';
import { RunControls, RunProgress } from '../components/RunProgress';
import Sequence from '../components/Sequence';
import { ManualRoutine, RoutineAction, RoutineStatus } from '../components/RoutineProgress';
import { StopSurvey, SurveyProgress } from '../components/PointingSurvey';
import { routineStatus } from '../routines';
import TestFrame from '../components/TestFrame';
import { focusEnded, guideDistance, guideEnded, guideStage, polarActive, surveyActive, surveyStatus, runEnded, runTaken, stepName } from '../format';
import { useCloudHold } from '../hooks/useCloudHold';
import { useCooling } from '../hooks/useCooling';
import { useGuideLoss } from '../hooks/useGuideLoss';
import { useExposureClock } from '../hooks/useExposureClock';
import { stepDraft, stepOf, useSavedDraft } from '../hooks/useRunDraft';
import { FlipResult } from '../components/FlipCheck';
import { useMayConfigure, useMayOperate, useRig } from '../hooks/useRig';
import { planEnded } from '../plan';
import { activeLoop, cameraFor } from '../rig';
import { hasFailedSave, runState } from '../runState';
import { RunPart } from '../components/PlanRun';

type Panel = 'sequence' | 'manual' | 'plan';

function firstStep(draft: ReturnType<typeof useSavedDraft>, run?: ExposureRun) {
  const step = stepOf(draft?.steps[0] ?? stepDraft(0, run?.request.steps[0]));
  if (!(step.seconds > 0 && step.seconds <= 3600 && step.count > 0)) return 'Edit step';
  const center = draft?.center ?? !!run?.request.center_on;
  return `${center && step.image_type === 'light' ? 'Centre · ' : ''}#1 · ${stepName(step)}`;
}

function RunToolbar({ camera, run, selected, mode, busy, picker, onPanel }: {
  camera: DeviceSummary;
  run?: ExposureRun;
  selected: Panel;
  mode: 'active' | 'paused' | 'idle';
  busy: boolean;
  picker: ReactNode;
  onPanel: () => void;
}) {
  const rig = useRig();
  const mayOperate = useMayOperate();
  const draft = useSavedDraft(camera.id, run);
  const active = run && !runEnded(run.stage);
  const paused = mode === 'paused';
  const plan = rig.director?.camera === camera.id ? rig.director.run : null;
  const focusing = rig.autofocus?.request.camera === camera.id && !focusEnded(rig.autofocus.stage);
  const aligning = rig.polar?.request.camera === camera.id && polarActive(rig.polar);
  const clock = useExposureClock(camera, rig.link === 'live');
  // Keep a completed run's result until the operator starts setting up the next one.
  const showRun = active || (selected === 'sequence' && !draft);
  const guide = plan && !planEnded(plan.stage) ? rig.director?.settings.guide : active ? run.request.guide : null;
  const guidedLight = !paused && guide && guide.settings.camera === rig.guiding?.request.settings.camera &&
    camera.running?.command === 'expose' && camera.running.image_type === 'light' && camera.running.save;
  const loss = useGuideLoss(guidedLight ? rig.guiding : null, guide);
  const managed = plan && !planEnded(plan.stage);
  const cooling = useCooling(camera, managed ? plan.stage : run?.stage,
    managed ? rig.director?.settings.cooling : run?.request.cooling);
  const cloud = useCloudHold(managed ? (plan.stage.stage === 'working' || plan.stage.stage === 'waiting' ? plan.cloud : undefined)
    : run?.stage.stage === 'running' ? run.cloud : undefined);
  const preview = activeLoop(rig.cameraLoops, camera.id);
  const routine = rig.routines?.active.find(r => r.camera === camera.id && r.hook !== 'safe' && r.hook !== 'unsafe');
  const review = rig.routines?.interrupted.find(r => r.camera === camera.id);
  const survey = rig.survey?.request.camera === camera.id ? surveyActive(rig.survey) : null;
  const { now, next, tone } = survey ? { ...surveyStatus(survey), tone: undefined } : preview ? {
    now: preview.stage.stage === 'finishing' ? 'Ending loop' : `Loop · ${preview.request.seconds} s`,
    next: preview.stage.stage === 'finishing' ? 'Manual' : `Preview #${preview.frames + (camera.running?.command === 'expose' ? 2 : 1)} · Unsaved`,
    tone: undefined,
  } : cloud ?? loss ?? (routine ? routineStatus(routine, paused)
    : review ? { now: 'Check equipment', next: 'Review ' + review.name, tone: 'paused' }
    : runState(rig, camera, showRun ? run : undefined));
  const action = routine ?? review;
  const routineControl = action && mayOperate ? <RoutineAction run={action} /> : null;
  const held = rig.automationHold && !preview && !survey;
  const checking = rig.recovery?.phase === 'checking';
  const mount = rig.devices.find(d => d.class === 'mount' && camera.looks_through.includes(d.id));
  const position = mount?.position_check;
  const fault = mount && mountFault(mount);
  const checkMount = position || (mount?.state?.class === 'mount' && mount.state.position_state === 'unknown');
  const recovery = checking ? 'Checking rig'
    : checkMount && mode === 'idle' && !camera.running && !focusing
      ? fault ? 'Mount fault' : position ? positionIssue[position.reason] : 'Position unknown'
    : !busy && mode === 'idle' &&
    (rig.recovery?.phase === 'review' || rig.recovery?.phase === 'blocked') ? 'Review needed' : null;
  const reservation = !held && !preview && !busy && (paused || mode === 'idle') &&
    equipment(rig.devices, camera.id, guide?.settings.camera).find(d => d.reservation);
  const saved = !held && next === null && showRun && run && runEnded(run.stage) ? runTaken(run) : null;
  const scheduled = mode === 'idle' && !busy && rig.director?.camera === camera.id ? rig.director.nightly : null;
  const ready = scheduled && !scheduled.suspended ? `Guard · ${nextNight(scheduled)}`
    : !mayOperate ? 'Waiting' : selected === 'manual' ? 'Expose' : selected === 'plan' ? 'Start plan'
    : firstStep(draft, run);
  const elapsed = active && !paused && camera.running?.command === 'expose' && camera.running.save
    ? clock?.elapsed : undefined;
  return (
    <div className="run-toolbar">
      {picker}
      <div className="run-status">
        <div className="run-now">
          <span>
            {paused && busy && now !== 'Paused' ? 'Now · Paused' : 'Now'}
            {clock && <span className="exposure-clock" role="timer" aria-label="Exposure left">{clock.text}</span>}
          </span>
          <strong className={recovery || (held && !busy && mode !== 'active') ? 'paused' : tone ?? mode} role="status">{recovery ?? (held && mode !== 'active' && !busy ? 'Equipment hold' : cooling ?? now)}</strong>
        </div>
        {checkMount ? <div className="run-next">
          <span>Next</span>
          <strong><Link to="/mount">{fault ? 'Check mount' : 'Verify position'}</Link></strong>
        </div> : reservation ? <ReservationLink device={reservation} /> : <div className="run-next">
          <span>{saved === null ? 'Next' : 'Saved'}</span>
          <strong>{held ? mode === 'active' ? 'Equipment hold' : 'Manual' : saved === null ? next ?? ready : `${saved} ${saved === 1 ? 'frame' : 'frames'}`}</strong>
        </div>}
        {survey && <div className="controls run-actions"><div className="row">
          <Link className="tool-link" to="/mount"><Crosshair size={16} />Survey</Link>
          {mayOperate && <StopSurvey id={survey.id} />}
        </div></div>}
        {aligning && <Link className="tool-link" to="/mount"><Crosshair size={16} />Alignment</Link>}
        {preview && mayOperate && <LoopControls camera={camera} preview={preview} />}
        {!preview && routineControl && mode === 'idle' && <div className="controls run-actions"><div className="row">{routineControl}</div></div>}
        {!preview && !survey && !aligning && !action && mode === 'idle' && selected === 'sequence' && mayOperate && camera.state?.class === 'camera' && !focusing && (
          <TestFrame key={camera.id} camera={camera} blocked={busy || checking} onPanel={onPanel} />
        )}
        {!preview && !survey && plan && !planEnded(plan.stage) && mayOperate && <PlanControls run={plan} busy={busy || !!review} onPanel={onPanel}>{routineControl}</PlanControls>}
        {!preview && !survey && active && mayOperate && (
          <RunControls key={camera.id} run={run} busy={busy || !!review} onPanel={onPanel}>
            {routineControl ?? (!focusing && <AbortControl device={camera} />)}
          </RunControls>
        )}
        {active && <RunProgress run={run} elapsed={elapsed} />}
      </div>
    </div>
  );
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
      {mayOperate && <ExposeControl camera={camera} test={paused} blocked={busy} toolbar />}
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

function RunGuide({ camera, expected }: { camera: DeviceSummary; expected?: string }) {
  const { guiding } = useRig();
  if (!guiding || !camera.looks_through.includes(guiding.mount)) return null;
  const { stage, calibration, rms, correction, request, retry_reason } = guiding;
  const held = stage.stage === 'held';
  if (guideEnded(stage) && !(held && expected === request.settings.camera)) return null;
  const problem = held ? stage.reason : calibration?.problem ??
    (retry_reason && (stage.stage === 'starting' || stage.stage === 'calibrating') ? 'Retrying calibration' : guiding.warning);
  return (
    <Link className="run-guide" to="/guiding" aria-label="Inspect guiding">
      <span><Target size={16} aria-hidden="true" />{held ? 'Guide hold' : guideStage(stage).text}
        {request.settings.predictive_pec && !held && !guiding.assistant && ' · PEC'}
        {rms && !held && <strong>{guideDistance(rms.total, request.settings.scale_arcsec)} RMS</strong>}
        <ArrowRight size={16} aria-hidden="true" />
      </span>
      {guiding.motion?.camera_px_hour && !held && <span>Following · {guiding.motion.body}</span>}
      {problem && <span className="attention">{problem}</span>}
      {correction?.problem && <span className="attention">{correction.problem} · Raw</span>}
    </Link>
  );
}

function RunPanel({ camera, run, busy, panel, onSelect, openPanel }: {
  openPanel: Ref<() => void>;
  camera: DeviceSummary;
  run?: ExposureRun;
  busy: boolean;
  panel: Panel;
  onSelect: (panel: Panel) => void;
}) {
  const { director, autofocus, safety, devices } = useRig();
  const focusing = autofocus?.request.camera === camera.id && !focusEnded(autofocus.stage);
  const mayOperate = useMayOperate();
  const active = run && !runEnded(run.stage);
  const paused = run?.stage.stage === 'paused' || (director?.camera === camera.id && director.run?.stage.stage === 'paused');
  const plan = director?.camera === camera.id && director.link ? director : null;
  const planned = plan?.run && !planEnded(plan.run.stage);
  const guide = planned || (!active && plan && panel === 'plan') ? plan.settings.guide?.settings.camera : run?.request.guide?.settings.camera;
  const [pausedPanel, setPausedPanel] = useState<Panel>('manual');
  const chosen = paused ? pausedPanel : panel;
  const setChosen = paused ? setPausedPanel : onSelect;
  const sidebar = useRef<HTMLElement>(null);
  useImperativeHandle(openPanel, () => () => {
    setChosen('manual');
    requestAnimationFrame(() => {
      const section = sidebar.current?.querySelector<HTMLElement>('.optical-panel');
      const equipment = section?.closest('details');
      if (equipment) equipment.open = true;
      section?.focus({ preventScroll: true });
      section?.scrollIntoView({ block: 'center' });
    });
  }, [setChosen]);
  const locked = active && !paused;
  const tab = planned ? (paused && chosen === 'manual' ? 'manual' : 'plan') : locked || (chosen === 'plan' && !plan) ? 'sequence' : chosen;
  return (
    <aside ref={sidebar} className="run-sidebar panel" aria-label="Run tools">
      {!locked && (!planned || paused) ? (
        <div role="group" className="run-tabs" aria-label="Run tools">
          {!planned && <button type="button" aria-pressed={tab === 'sequence'} onClick={() => setChosen('sequence')}>Sequence</button>}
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
      {!active && !planned && director?.nightly && <NightlyStarts key={director.nightly.id} director={director} compact />}
      <RoutineStatus camera={camera.id} toolbar />
      <RunGuide camera={camera} expected={planned ? plan.settings.guide?.settings.camera : active ? run.request.guide?.settings.camera : undefined} />
      {(planned || (tab !== 'plan' && (active || tab === 'manual' || focusing))) && (
        <RunFocus camera={camera} run={active ? run : undefined} plan={planned && plan.run ? plan.run : undefined} busy={busy} />
      )}
      {safety?.rehearsal && <FlipResult report={safety.rehearsal} compact />}
      {safety?.mount_limit && <p className="notice notice-warning" role="status">{safety.mount_limit}</p>}
      {planned && plan.run && <PlanActions key={plan.run.started_at_ms} camera={camera} run={plan.run} settings={plan.settings} />}
      {active && <RunActions key={run.started_at_ms} camera={camera} run={run} />}
      {planned && plan.run && <RunRules key={`plan-${plan.run.started_at_ms}`} camera={camera.id} run={plan.run} settings={plan.settings} />}
      {active && <RunRules key={`run-${run.started_at_ms}`} camera={camera.id} run={run} settings={run.request} />}
      <DeviceAccess devices={equipment(devices, camera.id, guide)} offer={!!planned || !!active || tab === 'manual'} />
      {(active || planned) && director?.nightly && <NightlyStarts key={director.nightly.id} director={director} compact />}
      {tab === 'manual' && <ManualRoutine camera={camera.id} busy={busy} />}
      {tab === 'manual' && <Manual camera={camera} paused={paused} busy={busy} />}
      {tab === 'sequence' && <Sequence camera={camera} run={run} busy={busy} />}
      {tab === 'plan' && plan && (
        <>
          <RunPart director={plan} toolbar={!!planned} />
          <Link className="tool-link" to="/plan">View plan <ArrowRight size={16} /></Link>
        </>
      )}
      {(locked || (planned && !paused)) && camera.state?.class === 'camera' && (
        <CaptureSettings camera={camera} state={camera.state} locked />
      )}
    </aside>
  );
}

export default function RunPage({ initial = 'sequence' }: { initial?: Panel }) {
  const rig = useRig();
  const { devices, run: session, loaded, exposureRuns, director } = rig;
  const mayConfigure = useMayConfigure();
  const { camera: chosen } = useParams();
  const [showStars, setShowStars] = useState(false);
  const openPanel = useRef<() => void>(null);
  const [choice, setPanel] = useState<Panel>();
  const cameras = devices.filter((d) => d.class === 'camera');
  const planned = director?.run && !planEnded(director.run.stage) ? director.camera : null;
  const aligning = rig.polar && polarActive(rig.polar) ? rig.polar.request.camera : null;
  const preview = activeLoop(rig.cameraLoops);
  const measuring = surveyActive(rig.survey);
  const survey = measuring?.request.camera;
  const camera = cameraFor(cameras, exposureRuns, chosen ?? survey ?? aligning ?? planned ?? preview?.request.camera);
  if (!cameras.length) {
    return (
      <>
      {director?.nightly && <NightlyStarts key={director.nightly.id} director={director} />}
      <FrameReview showStars={showStars} onShowStars={setShowStars}>
        <div className="empty empty-frame">
          <Aperture size={30} aria-hidden="true" />
          {loaded ? 'No camera' : 'Connecting…'}
          {loaded && <Link className="tool-link" to={mayConfigure ? '/setup' : '/devices'}>Set up</Link>}
        </div>
      </FrameReview>
      </>
    );
  }
  const picker = <CameraPicker cameras={cameras} selected={camera} />;
  if (!camera) return <div className="panel">{picker}</div>;
  const run = exposureRuns.find((r) => r.request.camera === camera.id);
  const active = camera.id !== planned && run && !runEnded(run.stage);
  const paused = camera.id === planned ? director?.run?.stage.stage === 'paused' : active && run.stage.stage === 'paused';
  const state = camera.state?.class === 'camera' ? camera.state : null;
  const frame = state?.last_frame;
  const focusing = rig.autofocus?.request.camera === camera.id && !focusEnded(rig.autofocus.stage);
  const routineBusy = rig.routines?.active.some(r => r.camera === camera.id && r.hook !== 'safe' && r.hook !== 'unsafe');
  const busy = rig.link !== 'live' || !!routineBusy || survey === camera.id || aligning === camera.id || focusing || !state || !!camera.running || !!camera.held_by || camera.connection.state !== 'connected' ||
    devices.some((d) => camera.looks_through.includes(d.id) && (
      (d.class !== 'mount' && (!!d.running || !!d.held_by)) ||
      (d.state?.class === 'focuser' && d.state.moving) ||
      (d.state?.class === 'filter_wheel' && d.state.moving) ||
      (d.state?.class === 'mount' && d.state.slewing)
    ));
  const panel = choice ?? (activeLoop(rig.cameraLoops, camera.id) ? 'manual' : initial);
  const selected = panel === 'plan' && (director?.camera !== camera.id || !director.link) ? 'sequence' : panel;
  const mode = paused ? 'paused' : active || camera.id === planned ? 'active' : 'idle';
  return (
    <div className="run-workspace" role="region" aria-label={active ? 'Active run' : 'Run'}>
      <RunToolbar
        camera={camera}
        run={camera.id === planned ? undefined : run}
        picker={picker}
        onPanel={() => openPanel.current?.()}
        selected={selected}
        mode={mode}
        busy={busy}
      />
      <FrameReview camera={camera.id} showStars={showStars} onShowStars={setShowStars}>
        {frame && state ? (
          <>
            <FrameViewer
              key={camera.id}
              caption={frame.retry_save != null && (
                <RetrySave key={frame.retry_save} camera={camera} issued={frame.retry_save} active={mode === 'active'}
                  reason={run && hasFailedSave(run, camera) && (run.stage.stage === 'retrying'
                    || (run.stage.stage === 'paused' && run.stage.reason?.startsWith('Save failed')))
                    ? run.stage.reason : undefined} />
              )}
              camera={camera.id}
              name={camera.name}
              run={session}
              frame={frame}
              analysis={state.last_analysis}
              showStars={showStars}
              onShowStars={setShowStars}
            />
            <FrameDetails showStars={showStars} frame={frame} analysis={state.last_analysis} solve={state.last_solve} />
          </>
        ) : (
          <LastSaved key={`${session}/${camera.id}`} camera={camera.id} showStars={showStars} onShowStars={setShowStars}>
            <div className="empty empty-frame viewfinder">
              <Aperture size={40} strokeWidth={1.5} aria-hidden="true" />
              {camera.running?.command === 'expose' ? 'Exposing…' : 'No frame'}
            </div>
          </LastSaved>
        )}
      </FrameReview>
      {measuring && camera.id === survey ? <SurveyProgress report={measuring} /> : <RunPanel
        key={`${camera.id} ${mode}`}
        camera={camera}
        run={camera.id === planned ? undefined : run}
        busy={busy}
        panel={selected}
        onSelect={setPanel}
        openPanel={openPanel}
      />}
    </div>
  );
}
