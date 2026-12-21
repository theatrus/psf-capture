import { type ReactNode, useState } from 'react';
import { useNavigate, useParams } from 'react-router-dom';
import type { CameraState, DeviceSummary, FrameSolve, FrameSummary } from '../api/types';
import ExposeControl from '../components/ExposeControl';
import FrameViewer from '../components/FrameViewer';
import { angle, dms, hms } from '../format';
import { useMayOperate, useRig } from '../hooks/useRig';

type Camera = DeviceSummary & { state: { class: 'camera' } & CameraState };
function Fact({ name, attention, children }: { name: string; attention?: boolean; children: ReactNode }) {
  return (
    <div>
      <dt>{name}</dt>
      <dd className={attention ? 'attention' : undefined}>{children}</dd>
    </div>
  );
}

const isCamera = (device: DeviceSummary): device is Camera => device.state?.class === 'camera';

/** Where a light points, once it has been solved. */
function Pointing({ frame, solve }: { frame: FrameSummary; solve: FrameSolve | null }) {
  if (frame.image_type !== 'light') return null;
  if (solve?.sequence !== frame.sequence) return <Fact name="Solved">Solving</Fact>;
  if (solve.result === 'failed') {
    return (
      <Fact name="Solved" attention>
        No. {solve.reason}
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
      {solution.mount_offset_arcsec !== null && <Fact name="Mount off by">{angle(solution.mount_offset_arcsec)}</Fact>}
    </>
  );
}

export default function ImagePage() {
  const { devices, run, loaded } = useRig();
  const mayOperate = useMayOperate();
  const { camera: chosen } = useParams();
  const navigate = useNavigate();
  const [showStars, setShowStars] = useState(true);
  const cameras = devices.filter(isCamera);
  const camera = chosen ? cameras.find((c) => c.id === chosen) : cameras[0];

  if (!cameras.length) {
    return <p className="empty">{loaded ? 'The rig has no camera.' : 'Waiting for the daemon.'}</p>;
  }
  const frame = camera?.state.last_frame;
  // While a frame is measured, the last one's values stay up, named as such.
  const analysis = camera?.state.last_analysis ?? null;
  const stats = analysis?.result === 'done' ? analysis.stats : null;
  return (
    <div className="image-page">
      <div className="image-tools">
        {(cameras.length > 1 || !camera) && (
          <select
            aria-label="Camera"
            value={camera?.id ?? ''}
            onChange={(event) => navigate(`/image/${encodeURIComponent(event.target.value)}`)}
          >
            {!camera && <option value="">No camera {chosen}</option>}
            {cameras.map((c) => (
              <option key={c.id} value={c.id}>
                {c.name}
              </option>
            ))}
          </select>
        )}
        {camera && mayOperate && <ExposeControl key={camera.id} camera={camera} />}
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
        <p className="empty">{camera ? `No frame yet.${mayOperate ? ' Take one with Expose.' : ''}` : 'Choose a camera.'}</p>
      )}
      {frame && (
        <dl className="frame-facts">
          <Fact name="Frame">
            #{frame.sequence}, {frame.exposure_seconds} s
          </Fact>
          <Fact name="File">{frame.file ? frame.file.split('/').pop() : 'Not saved'}</Fact>
          {analysis?.sequence !== frame.sequence ? (
            <Fact name="Measured">{stats ? `Measuring, showing #${analysis?.sequence}` : 'Measuring'}</Fact>
          ) : (
            analysis.result === 'failed' && (
              <Fact name="Measured" attention>
                No. {analysis.reason}
              </Fact>
            )
          )}
          {stats && (
            <>
              <Fact name="Mean">{stats.mean_adu.toFixed(0)} ADU</Fact>
              <Fact name="Max">{stats.max_adu} ADU</Fact>
              <Fact name="Background">
                {stats.background_adu.toFixed(0)} ADU, noise {stats.noise_adu.toFixed(1)}
              </Fact>
              <Fact name="Stars">
                {stats.star_count}
                {stats.saturated_count > 0 && `, ${stats.saturated_count} saturated`}
                {stats.star_count > stats.stars.length && `, brightest ${stats.stars.length} marked`}
              </Fact>
            </>
          )}
          {stats?.hfr && (
            <Fact name="HFR">
              {stats.hfr.median.toFixed(2)} ± {stats.hfr.spread.toFixed(2)} px
            </Fact>
          )}
          <Pointing frame={frame} solve={camera?.state.last_solve ?? null} />
        </dl>
      )}
    </div>
  );
}
