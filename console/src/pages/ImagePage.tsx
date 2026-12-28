import { type ReactNode, useState } from 'react';
import { ImageOff } from 'lucide-react';
import { Link, useParams } from 'react-router-dom';
import type { FrameSolve, FrameSummary } from '../api/types';
import AbortControl from '../components/AbortControl';
import CameraPicker from '../components/CameraPicker';
import CaptureSettings from '../components/CaptureSettings';
import ExposeControl from '../components/ExposeControl';
import FrameViewer from '../components/FrameViewer';
import { RunControls, RunProgress } from '../components/RunProgress';
import { cameraFor } from '../rig';
import { angle, dms, hms, runEnded, words } from '../format';
import { useMayOperate, useRig } from '../hooks/useRig';

function Fact({ name, attention, children }: { name: string; attention?: boolean; children: ReactNode }) {
  return (
    <div>
      <dt>{name}</dt>
      <dd className={attention ? 'attention' : undefined}>{children}</dd>
    </div>
  );
}

/** Where a light points, once it has been solved. */
function Pointing({ frame, solve }: { frame: FrameSummary; solve: FrameSolve | null }) {
  if (frame.image_type !== 'light') return null;
  if (solve?.sequence !== frame.sequence) return <Fact name="Solved">Solving</Fact>;
  if (solve.result === 'failed') {
    return (
      <Fact name="Solved" attention>
        Failed. {solve.reason}
      </Fact>
    );
  }
  const { solution } = solve;
  const size = (pixels: number) => angle(pixels * solution.scale_arcsec);
  return (
    <>
      <Fact name="Centre">
        {hms(solution.ra_hours)}, {dms(solution.dec_degrees)} (J2000)
      </Fact>
      <Fact name="Field">
        {size(frame.width)} × {size(frame.height)}, {solution.scale_arcsec.toFixed(2)}″/px
      </Fact>
      <Fact name="Rotation">
        {solution.rotation_degrees.toFixed(1)}°{solution.mirrored && ', mirrored'}
      </Fact>
      {solution.mount_offset_arcsec !== null && <Fact name="Mount offset">{angle(solution.mount_offset_arcsec)}</Fact>}
    </>
  );
}

export default function ImagePage() {
  const { devices, run, loaded, exposureRuns } = useRig();
  const mayOperate = useMayOperate();
  const { camera: chosen } = useParams();
  const [showStars, setShowStars] = useState(true);
  const cameras = devices.filter((d) => d.class === 'camera');
  const camera = cameraFor(cameras, exposureRuns, chosen);
  const active = exposureRuns.find((r) => r.request.camera === camera?.id && !runEnded(r.stage));

  if (!cameras.length) {
    return <p className="empty">{loaded ? 'No camera' : 'Connecting…'}</p>;
  }
  const state = camera?.state?.class === 'camera' ? camera.state : null;
  const frame = state?.last_frame;
  // While a frame is measured, the last one's values stay up, named as such.
  const analysis = state?.last_analysis ?? null;
  const stats = analysis?.result === 'done' ? analysis.stats : null;
  return (
    <div className="image-page">
      <div className="image-tools panel">
        <CameraPicker cameras={cameras} selected={camera} page="image" />
        {camera && active && (
          <div className="run-monitor">
            <RunProgress camera={camera} run={active} />
          </div>
        )}
        {camera && mayOperate && (
          active ? (
            <RunControls key={camera.id} run={active}>
              <AbortControl device={camera} />
            </RunControls>
          ) : state && <ExposeControl key={camera.id} camera={camera} />
        )}
        {camera && (
          <Link className="tool-link" to={`/runs/${encodeURIComponent(camera.id)}`}>
            {active ? 'Run details' : mayOperate ? 'New run' : 'View runs'}
          </Link>
        )}
      </div>
      {camera && frame ? (
        <FrameViewer
          key={camera.id}
          camera={camera.id}
          name={camera.name}
          run={run}
          frame={frame}
          analysis={analysis}
          showStars={showStars}
          onShowStars={setShowStars}
        />
      ) : (
        <div className="empty empty-frame">
          <ImageOff size={30} aria-hidden="true" />
          {!camera ? 'Select camera' : !state ? 'Waiting for camera' : camera.running?.command === 'expose' ? 'Exposing…' : 'No frame'}
          {camera && 'reason' in camera.connection && <span className="attention">{camera.connection.reason}</span>}
        </div>
      )}
      {camera && state && (
        <aside className="capture-sidebar panel" aria-label="Camera details">
          <CaptureSettings key={camera.id} camera={camera} state={state} locked={!!active} />
          {frame && (
            <dl className="frame-facts" aria-label="Frame details">
              <Fact name="Frame">
                #{frame.sequence}, {frame.exposure_seconds} s
              </Fact>
              <Fact name="Frame type">{words(frame.image_type)}</Fact>
              {analysis?.sequence !== frame.sequence ? (
                <Fact name="Measured">{stats ? `Measuring, showing #${analysis?.sequence}` : 'Measuring'}</Fact>
              ) : (
                analysis.result === 'failed' && (
                  <Fact name="Measured" attention>
                    Failed. {analysis.reason}
                  </Fact>
                )
              )}
              {stats && (
                <Fact name="Stars">
                  {stats.star_count}
                  {stats.saturated_count > 0 && `, ${stats.saturated_count} saturated`}
                  {stats.star_count > stats.stars.length && `, brightest ${stats.stars.length} marked`}
                </Fact>
              )}
              {stats?.hfr && (
                <Fact name="HFR">
                  {stats.hfr.median.toFixed(2)} ± {stats.hfr.spread.toFixed(2)} px
                </Fact>
              )}
              {stats && (
                <>
                  <Fact name="Mean">{stats.mean_adu.toFixed(0)} ADU</Fact>
                  <Fact name="Max">{stats.max_adu} ADU</Fact>
                  <Fact name="Background">
                    {stats.background_adu.toFixed(0)} ADU, noise {stats.noise_adu.toFixed(1)}
                  </Fact>
                </>
              )}
              <Fact name="Started">{new Date(frame.started_at_ms).toLocaleTimeString()}</Fact>
              <Fact name="File">{frame.file ? frame.file.split('/').pop() : 'Not saved'}</Fact>
              <Pointing frame={frame} solve={state.last_solve} />
            </dl>
          )}
        </aside>
      )}
    </div>
  );
}
