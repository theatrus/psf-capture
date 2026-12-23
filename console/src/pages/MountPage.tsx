import { useState } from 'react';
import { cancelCentering, startCentering } from '../api/client';
import type { Centering, CenteringLook, DeviceSummary } from '../api/types';
import AbortControl from '../components/AbortControl';
import HomeControls from '../components/HomeControls';
import TargetFields from '../components/TargetFields';
import { angle, centeringEnded, centeringStage, dms, hms } from '../format';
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
  return (
    <form
      className="controls"
      aria-label="Centre on a target"
      onSubmit={(event) => {
        event.preventDefault();
        if (on) void send(() => startCentering({ camera, on }));
      }}
    >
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
        <button type="submit" className="primary" disabled={sending || !on}>
          Slew and centre
        </button>
      </div>
      <p className="muted">
        The mount slews there, the camera takes a frame, and the mount is corrected until the target is in the middle.
      </p>
      {error && (
        <p className="command-error" role="alert">
          {error}
        </p>
      )}
    </form>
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
  return (
    <section className="focus-run" aria-label={centeringEnded(stage) ? 'Last target' : 'Centring'}>
      <p className={`notice ${tone ? `notice-${tone}` : 'focus-stage'}`} role="status">
        {text}
      </p>
      <dl className="frame-facts">
        <div>
          <dt>Target</dt>
          <dd>
            {name && `${name}, `}
            {hms(ra_hours, 1)}, {dms(dec_degrees)} (J2000)
          </dd>
        </div>
        <div>
          <dt>Within</dt>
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
              <th scope="col">How far off</th>
            </tr>
          </thead>
          <tbody>
            {looks.map((look, index) => (
              <tr key={index}>
                <td>
                  {index + 1}, {look.seconds} s
                </td>
                <td>{found(look)}</td>
              </tr>
            ))}
          </tbody>
        </table>
      )}
    </section>
  );
}

export default function MountPage() {
  const { devices, centering, loaded } = useRig();
  const mayOperate = useMayOperate();
  const lost = devices.filter((d) => d.state?.class === 'mount' && d.state.position_state === 'unknown');
  const mounts = devices.filter((d) => d.class === 'mount').map((d) => d.id);
  const cameras = devices.filter((d) => d.looks_through.some((id) => mounts.includes(id)));
  if (!cameras.length && !centering) {
    return <p className="empty">{loaded ? 'The rig has no camera on a mount.' : 'Waiting for the daemon.'}</p>;
  }
  const running = centering && !centeringEnded(centering.stage);
  return (
    <div className="focus-page">
      {lost.map((mount) => (
        <section key={mount.id} className="controls lost-mount" aria-label={mount.name}>
          {mount.state?.class === 'mount' && mount.state.slewing ? (
            <p className="notice focus-stage" role="status">
              {mount.name} is searching for home
            </p>
          ) : (
            <p className="notice notice-error" role="status">
              {mount.name} has lost its position, so it goes nowhere until it is found again.
            </p>
          )}
          {'reason' in mount.connection && <p className="attention">{mount.connection.reason}</p>}
          {mayOperate && mount.state?.class === 'mount' && <HomeControls device={mount} state={mount.state} />}
          {mayOperate && <AbortControl device={mount} />}
        </section>
      ))}
      {mayOperate &&
        (running ? (
          <Cancel />
        ) : (
          cameras.length > 0 && <StartForm cameras={cameras} devices={devices} last={centering} />
        ))}
      {centering ? <Report centering={centering} /> : <p className="empty">No target yet.</p>}
    </div>
  );
}
