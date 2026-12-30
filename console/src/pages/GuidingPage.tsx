import { useState } from 'react';
import { Repeat2 } from 'lucide-react';
import { dither, startGuiding, startLoop, stopGuiding } from '../api/client';
import type { DeviceSummary, Guiding } from '../api/types';
import GuideChart, { GuideTable } from '../components/GuideChart';
import GuideFields from '../components/GuideFields';
import CalibrationReport from '../components/CalibrationReport';
import GuideFrame from '../components/GuideFrame';
import GuideDarks from '../components/GuideDarks';
import { AssistantForm, AssistantReport } from '../components/GuideAssistant';
import PulseTest from '../components/PulseTest';
import LoopControls from '../components/LoopControls';
import { activeLoop } from '../rig';
import { guideDistance, guideEnded, guideStage } from '../format';
import { guideCameras, guideDraft, guidedBy, policyLabel, settingsOf } from '../guide';
import { useMayOperate, useRig } from '../hooks/useRig';
import { useGuideLoss } from '../hooks/useGuideLoss';
import { useSend } from '../hooks/useSend';

function Bench({ cameras, last }: { cameras: DeviceSummary[]; last: Guiding | null }) {
  const { cameraLoops, devices, link, guideDarks } = useRig();
  const mayOperate = useMayOperate();
  const [draft, setDraft] = useState(() => {
    const initial = guideDraft(cameras, last?.request.settings);
    const stack = guideDarks.job;
    const covered = stack?.active && cameras.find(c => c.id === stack.camera);
    if (covered) return { ...guidedBy(initial, covered), seconds: String(stack.exposure_ms / 1000) };
    const looping = cameras.find(c => activeLoop(cameraLoops, c.id));
    return looping && looping.id !== initial.camera ? guidedBy(initial, looping) : initial;
  });
  const [recalibrate, setRecalibrate] = useState(false);
  const { sending, error, send } = useSend();
  const settings = settingsOf(draft);
  const camera = cameras.find(c => c.id === draft.camera);
  const preview = activeLoop(cameraLoops, draft.camera);
  const failure = cameraLoops.find(p => p.request.camera === draft.camera)?.stage;
  const mount = devices.find(d => d.class === 'mount' && camera?.looks_through.includes(d.id));
  const seconds = Number(draft.seconds);
  const building = !!guideDarks.job?.active && guideDarks.job.camera === draft.camera;
  const busy = building || sending || link !== 'live' || !camera || camera.connection.state !== 'connected' ||
    !!camera.running || !!camera.held_by || !!preview;
  return (
    <>
      {camera && last?.assistant && !preview && !building && camera.id === last.request.settings.camera ?
        <Report guiding={last} devices={devices} /> : camera && <GuideFrame camera={camera} />}
      {mayOperate && (
        <div className="guide-tools">
          {camera && preview ? (
            <section className="panel controls guide-form guide-loop">
              <div className="star-title"><h3>Loop · {preview.request.seconds} s</h3><span>Unsaved</span></div>
              <p>{camera.name} · {preview.frames} {preview.frames === 1 ? 'preview' : 'previews'}</p>
              <LoopControls camera={camera} preview={preview} />
            </section>
          ) : (
            <form
              className="panel controls guide-form"
              aria-label="Guide"
              onSubmit={(event) => {
                event.preventDefault();
                if (settings && !busy && seconds <= 60) void send(() => startGuiding({ settings, recalibrate }));
              }}
            >
              <h3>Guide settings</h3>
              <fieldset className="guide-settings" disabled={building}>
                <GuideFields draft={draft} cameras={cameras} onChange={setDraft} />
              </fieldset>
              <label className="check">
                <input type="checkbox" checked={recalibrate} onChange={(e) => setRecalibrate(e.target.checked)} />
                Recalibrate
              </label>
              <div className="row">
                <button type="button" disabled={busy || !(seconds > 0 && seconds <= 60)}
                  title="Repeat unsaved guide previews" onClick={() => void send(() =>
                    startLoop({ camera: draft.camera, seconds, image_type: 'light' }))}>
                  <Repeat2 size={16} aria-hidden="true" /> Loop
                </button>
                <button type="submit" className="primary" disabled={busy || !settings || seconds > 60}>
                  Start guiding
                </button>
              </div>
              {seconds > 60 ? <p className="attention">Use up to 60 s</p> : <p className="muted">Calibration moves the mount.</p>}
              {failure?.stage === 'failed' && <p className="attention">Loop stopped · {failure.reason}</p>}
              {error && (
                <p className="command-error" role="alert">
                  {error}
                </p>
              )}
            </form>
          )}
          {camera && !preview && <GuideDarks key={'darks-' + camera.id} camera={camera} seconds={seconds} busy={busy}
            onUse={value => setDraft({ ...draft, seconds: String(value) })} />}
          {camera && !preview && !building && <AssistantForm key={'assistant-' + camera.id} settings={settings} busy={busy} />}
          {mount && <PulseTest key={'pulses-' + mount.id} mount={mount} />}
        </div>
      )}
    </>
  );
}

function Controls({ guiding }: { guiding: Guiding }) {
  const [pixels, setPixels] = useState('5');
  const { sending, error, send } = useSend();
  const steady = guiding.stage.stage === 'guiding';
  if (guiding.assistant) {
    const { duration_seconds, elapsed_seconds, samples, pulses } = guiding.assistant;
    return (
      <div className="panel controls guide-actions">
        <div className="row">
          <strong>{pulses ? `Backlash · ${pulses} ${pulses === 1 ? 'pulse' : 'pulses'}` :
            `${Math.max(0, duration_seconds - elapsed_seconds)} s left · ${samples} ${samples === 1 ? 'sample' : 'samples'}`}</strong>
          <button type="button" disabled={sending} onClick={() => void send(stopGuiding)}>Cancel test</button>
        </div>
        {error && <p className="command-error" role="alert">{error}</p>}
      </div>
    );
  }
  return (
    <div className="panel controls guide-actions">
      <div className="row">
        <button type="button" disabled={sending} onClick={() => void send(stopGuiding)}>
          Stop guiding
        </button>
        <label>
          Max (px)
          <input
            type="number"
            inputMode="decimal"
            step="any"
            value={pixels}
            onChange={(e) => setPixels(e.target.value)}
          />
        </label>
        <button
          type="button"
          disabled={sending || !steady || !(Number(pixels) > 0)}
          onClick={() => void send(() => dither(Number(pixels)))}
        >
          Dither
        </button>
      </div>
      {error && (
        <p className="command-error" role="alert">
          {error}
        </p>
      )}
    </div>
  );
}

function Report({ guiding, devices }: { guiding: Guiding; devices: readonly DeviceSummary[] }) {
  const { stage, rms, steps, calibration, warning, request, started_at_ms } = guiding;
  const { camera, scale_arcsec: scale, predictive_pec: pec } = request.settings;
  const { text, tone } = guideStage(stage);
  const loss = useGuideLoss(guiding);
  const last = steps[steps.length - 1];
  return (
    <section className="panel report" aria-label={guideEnded(stage) ? 'Last guiding' : 'Active guiding'}>
      {guideEnded(stage) && <h3>Last session</h3>}
      <p className={`notice ${tone ? `notice-${tone}` : 'focus-stage'}`} role="status">
        {guiding.assistant && stage.stage === 'ended' ? guiding.assistant.complete ? 'Test complete' : 'Test cancelled' : loss?.now ?? text}
      </p>
      {guiding.assistant && <AssistantReport test={guiding.assistant} scale={scale} active={!guideEnded(stage)} />}
      {guiding.retry_reason && <p className="muted">Retry · {guiding.retry_reason}</p>}
      {warning && !guideEnded(stage) && <p className="attention">{warning}</p>}
      {guiding.correction?.problem && <p className="attention">{guiding.correction.problem} · Using raw frames</p>}
      {rms && (
        <dl className="guide-rms" aria-label="RMS error">
          <div>
            <dt>RMS error</dt>
            <dd>{guideDistance(rms.total, scale)}</dd>
          </div>
          <div>
            <dt>RA</dt>
            <dd>{guideDistance(rms.ra, scale)}</dd>
          </div>
          <div>
            <dt>Dec</dt>
            <dd>{guideDistance(rms.dec, scale)}</dd>
          </div>
        </dl>
      )}
      {steps.length > 0 && <GuideChart steps={steps} scale={scale} />}
      <dl className="frame-facts">
        <div>
          <dt>Camera</dt>
          <dd>
            {devices.find((d) => d.id === camera)?.name ?? camera}, {request.settings.seconds} s
          </dd>
        </div>
        <div>
          <dt>Started</dt>
          <dd>{new Date(started_at_ms).toLocaleString()}</dd>
        </div>
        {guiding.motion && <>
          <div><dt>Moving target</dt><dd>{guiding.motion.body}</dd></div>
          <div><dt>East</dt><dd>{guiding.motion.east_arcsec_hour.toFixed(1)}″/h</dd></div>
          <div><dt>North</dt><dd>{guiding.motion.north_arcsec_hour.toFixed(1)}″/h</dd></div>
          {guiding.motion.camera_px_hour && <div>
            <dt>Lock X, Y</dt><dd>{guiding.motion.camera_px_hour.map(v => v.toFixed(1)).join(', ')} px/h</dd>
          </div>}
          <div><dt>Rate at</dt><dd>{new Date(guiding.motion.at_ms).toLocaleTimeString()}</dd></div>
        </>}
        {guiding.correction && guiding.correction.mode !== 'off' && (
          <div>
            <dt>Correction</dt>
            <dd>{guiding.correction.mode === 'dark' ? 'Dark' : 'Defects'} · {new Date(guiding.correction.id).toLocaleString()}</dd>
          </div>
        )}
        {last && (
          <div>
            <dt>Star</dt>
            <dd>
              SNR {last.snr.toFixed(0)}, HFD {last.hfd.toFixed(1)} px
            </dd>
          </div>
        )}
        {!guiding.assistant && <div>
          <dt>RA guide</dt>
          <dd>{pec ? 'Predictive PEC' : 'Hysteresis'}</dd>
        </div>}
        {!guiding.assistant && pec && <div>
          <dt>Worm</dt>
          <dd>{pec.worm_seconds ? `${pec.worm_seconds} s`
            : last?.pec_period_seconds ? `Auto · ${last.pec_period_seconds.toFixed(1)} s` : 'Auto'}</dd>
        </div>}
        {!guiding.assistant && <div>
          <dt>Poor calibration</dt>
          <dd>{policyLabel(request.settings.poor_calibration)}</dd>
        </div>}
      </dl>
      {calibration && <CalibrationReport calibration={calibration} held={stage.stage === 'held'} />}
      {steps.length > 0 && <GuideTable steps={steps} scale={scale} />}
    </section>
  );
}

export default function GuidingPage() {
  const { devices, guiding, loaded } = useRig();
  const mayOperate = useMayOperate();
  const cameras = guideCameras(devices);
  if (!cameras.length && !guiding) {
    const unsupported = devices.some((d) => d.state?.class === 'mount' && !d.state.can_guide);
    return <p className="empty">{!loaded ? 'Connecting…' : unsupported ? 'No pulse guiding' : 'No mounted camera'}</p>;
  }
  const running = guiding && !guideEnded(guiding.stage);
  const camera = cameras.find(c => c.id === guiding?.request.settings.camera);
  return (
    <div className="workspace guiding">
      {running ? (
        <>
          {camera && <GuideFrame camera={camera} guiding={guiding} />}
          <div className="guide-tools">
            {mayOperate && <Controls guiding={guiding} />}
            <Report guiding={guiding} devices={devices} />
          </div>
        </>
      ) : cameras.length > 0 && <Bench key={guiding?.started_at_ms} cameras={cameras} last={guiding} />}
      {guiding && !running && (!guiding.assistant || !cameras.length) && <Report guiding={guiding} devices={devices} />}
    </div>
  );
}
