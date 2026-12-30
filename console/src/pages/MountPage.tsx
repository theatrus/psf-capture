import { useState } from 'react';
import { cancelCentering, startCentering, verifyAngle } from '../api/client';
import type { Centering, CenteringLook, DeviceSummary } from '../api/types';
import AbortControl from '../components/AbortControl';
import DeviceCard from '../components/DeviceCard';
import { FlipCheck, FlipResult } from '../components/FlipCheck';
import HomeControls from '../components/HomeControls';
import HomeEvidence from '../components/HomeEvidence';
import { homeBlocked, findingHome, mountFault } from '../home';
import TargetFields from '../components/TargetFields';
import Refraction from '../components/Refraction';
import { Survey } from '../components/PointingSurvey';
import { PolarAlign } from '../components/PolarAlign';
import { flipBusy, flipHeld, isTimed } from '../flip';
import { angle, centeringEnded, centeringStage, dms, hms, polarActive, surveyActive } from '../format';
import { useMayOperate, useRig } from '../hooks/useRig';
import { useSend } from '../hooks/useSend';
import { filtersOf, mostEquipped } from '../rig';
import { targetDraft, targetOf } from '../target';

function StartForm({
  cameras,
  devices,
  last,
}: {
  cameras: DeviceSummary[];
  devices: readonly DeviceSummary[];
  last: Centering | null;
}) {
  const known = cameras.find((c) => c.id === last?.request.camera);
  const [camera, setCamera] = useState((known ?? mostEquipped(cameras)).id);
  const [draft, setDraft] = useState(() => targetDraft(last?.request.on));
  const { sending, error, send } = useSend();
  const on = targetOf(draft);
  const selected = cameras.find((c) => c.id === camera);
  const mount = devices.find((d) => d.class === 'mount' && selected?.looks_through.includes(d.id));
  const ready = mount?.state?.class === 'mount' && mount.state.position_state !== 'unknown';
  return (
    <>
      <form
        className="panel controls mount-form"
        aria-label="Centre target"
        onSubmit={(event) => {
          event.preventDefault();
          if (on && ready && !sending) void send(() => startCentering({ camera, on }));
        }}
      >
        <h3>Centre target</h3>
        {cameras.length > 1 && (
          <div className="row">
            <label>
              Camera
              <select value={camera} onChange={(e) => setCamera(e.target.value)}>
                {cameras.map((c) => (
                  <option key={c.id} value={c.id}>
                    {c.name}
                  </option>
                ))}
              </select>
            </label>
          </div>
        )}
        <TargetFields draft={draft} filters={filtersOf(devices, camera)} onChange={setDraft} />
        <div className="row">
          <button type="submit" className="primary" disabled={sending || !on || !ready}>
            Slew & centre
          </button>
        </div>
        {error && <p className="command-error" role="alert">{error}</p>}
      </form>
      <Refraction key={'air-' + camera} on={on} />
      {ready && isTimed(mount) && <FlipCheck key={camera} camera={camera} on={on} />}
    </>
  );
}

function Cancel() {
  const { sending, error, send } = useSend();
  return (
    <div className="controls">
      <div className="row">
        <button type="button" disabled={sending} onClick={() => void send(cancelCentering)}>
          Cancel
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

const found = ({ result }: CenteringLook) =>
  result.result === 'solved' ? angle(result.off_arcsec) : `Not solved. ${result.reason}`;

function Report({ centering }: { centering: Centering }) {
  const { stage, looks, request, started_at_ms } = centering;
  const { name, ra_hours, dec_degrees, tolerance_arcsec } = request.on;
  const { text, tone } = centeringStage(stage);
  const mayOperate = useMayOperate();
  const { sending, send, error } = useSend();
  return (
    <section className="panel report" aria-label={centeringEnded(stage) ? 'Last target' : 'Centring'}>
      <p className={`notice ${tone ? `notice-${tone}` : 'focus-stage'}`} role="status">
        {text}
      </p>
      {stage.stage === 'rotating' && stage.manual && mayOperate && (
        <div className="controls">
          <div className="row">
            <strong>Measured {stage.measured.toFixed(2)}°</strong>
            <button type="button" className="primary" disabled={sending}
              onClick={() => void send(() => verifyAngle({ started_at_ms, looks: looks.length }))}>Verify</button>
          </div>
          {error && <p className="command-error" role="alert">{error}</p>}
        </div>
      )}
      <dl className="frame-facts">
        {request.on.angle && <div><dt>Sky angle</dt><dd>{request.on.angle.degrees}° ± {request.on.angle.tolerance}°</dd></div>}
        <div>
          <dt>Target</dt>
          <dd>
            {name && `${name}, `}
            {hms(ra_hours, 1)}, {dms(dec_degrees)} (J2000)
          </dd>
        </div>
        <div>
          <dt>Tolerance</dt>
          <dd>{angle(tolerance_arcsec)}</dd>
        </div>
        <div>
          <dt>Started</dt>
          <dd>{new Date(started_at_ms).toLocaleString()}</dd>
        </div>
      </dl>
      {looks.length > 0 && (
        <table className="run-table">
          <thead>
            <tr>
              <th scope="col">Frame</th>
              <th scope="col">Offset</th>
              <th scope="col">Angle</th>
            </tr>
          </thead>
          <tbody>
            {looks.map((look, index) => (
              <tr key={index}>
                <td>
                  {index + 1}, {look.seconds} s
                </td>
                <td>{found(look)}</td>
                <td>{look.result.result === 'solved' ? `${look.result.solution.rotation_degrees.toFixed(2)}°` : '—'}</td>
              </tr>
            ))}
          </tbody>
        </table>
      )}
    </section>
  );
}

export default function MountPage() {
  const { devices, centering, loaded, safety, polar, survey } = useRig();
  const surveying = surveyActive(survey);
  const aligning = polarActive(polar) || !!surveying;
  const mayOperate = useMayOperate();
  const lost = devices.filter((d) => d.class === 'mount' && (homeBlocked(d) || (d.state?.class === 'mount' && d.state.position_state === 'unknown')));
  const recovery = lost.some(d => homeBlocked(d) || mountFault(d));
  const mounts = devices.filter((d) => d.class === 'mount');
  const available = [...mounts.filter((d) => !lost.includes(d)), ...devices.filter((d) => d.class === 'rotator')];
  const cameras = devices.filter((d) => d.class === 'camera' && mounts.some((m) => d.looks_through.includes(m.id)));
  const slewCameras = cameras.filter((camera) => mounts.some((m) => camera.looks_through.includes(m.id) &&
    (m.state?.class !== 'mount' || m.state.controls?.slew !== false)));
  if (!mounts.length && !centering && !polar && !survey) {
    return <p className="empty">{loaded ? 'No mount' : 'Connecting…'}</p>;
  }
  const running = centering && !centeringEnded(centering.stage);
  return (
    <div className="workspace mount">
      <div className="mount-target">
        {safety?.mount_limit && <p className="notice notice-warning" role="status">{safety.mount_limit}</p>}
        {available.filter((m) => m.home).map((m) => <HomeEvidence device={m} key={m.id} />)}
        {!recovery && !surveying && (!running || aligning) && <PolarAlign cameras={slewCameras} />}
        {!recovery && (surveying || (!running && !aligning)) && <Survey cameras={slewCameras} />}
        {!aligning && safety?.rehearsal && <FlipResult report={safety.rehearsal} />}
        {lost.map((mount) => (
          <section key={mount.id} className="panel controls lost-mount" aria-label={mount.name}>
            {mountFault(mount) ? <p className="notice notice-error" role="status">{mount.name} · Mount fault</p>
              : homeBlocked(mount) ? <HomeEvidence device={mount} /> : mount.state?.class === 'mount' && mount.state.slewing ? (
              <p className="notice focus-stage" role="status">
                {mount.name} · Homing
              </p>
            ) : (
              <p className="notice notice-error" role="status">
                {mount.name} · Position unknown. Movement blocked.
              </p>
            )}
            {'reason' in mount.connection && <p className="attention">{mount.connection.reason}</p>}
            {mayOperate && !findingHome(mount) && mount.state?.class === 'mount' && <HomeControls device={mount} state={mount.state} />}
            {mayOperate && <AbortControl device={mount} />}
          </section>
        ))}
        {!recovery && !aligning && mayOperate && !flipBusy(safety?.rehearsal) && !flipHeld(safety?.rehearsal) &&
          (running ? (
            <Cancel />
          ) : (
            slewCameras.length > 0 && <StartForm cameras={slewCameras} devices={devices} last={centering} />
          ))}
        {!aligning && (centering ? <Report centering={centering} /> : !mayOperate && cameras.length > 0 && <p className="empty">No target</p>)}
        {!cameras.length && !centering && <p className="empty">No mounted camera</p>}
      </div>
      {available.length > 0 && (
        <div className="mount-devices">
          {available.map((mount) => (
            <DeviceCard key={mount.id} device={mount} showSlew={!cameras.length} showHome={false} />
          ))}
        </div>
      )}
    </div>
  );
}
