import { useState } from 'react';
import { useNavigate, useParams } from 'react-router-dom';
import type { CameraState, DeviceSummary } from '../api/types';
import ExposeControl from '../components/ExposeControl';
import FrameViewer from '../components/FrameViewer';
import { useMayOperate, useRig } from '../hooks/useRig';

type Camera = DeviceSummary & { state: { class: 'camera' } & CameraState };
const isCamera = (device: DeviceSummary): device is Camera => device.state?.class === 'camera';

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
  const brightest = stats?.stars[0];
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
          <div>
            <dt>Frame</dt>
            <dd>
              #{frame.sequence}, {frame.exposure_seconds} s
            </dd>
          </div>
          <div>
            <dt>File</dt>
            <dd>{frame.file ? frame.file.split('/').pop() : 'Not saved'}</dd>
          </div>
          {analysis?.sequence !== frame.sequence ? (
            <div>
              <dt>Measured</dt>
              <dd>{stats ? `Measuring, showing #${analysis?.sequence}` : 'Measuring'}</dd>
            </div>
          ) : (
            analysis.result === 'failed' && (
              <div>
                <dt>Measured</dt>
                <dd className="attention">No. {analysis.reason}</dd>
              </div>
            )
          )}
          {stats && (
            <>
              <div>
                <dt>Mean</dt>
                <dd>{stats.mean_adu.toFixed(0)} ADU</dd>
              </div>
              <div>
                <dt>Max</dt>
                <dd>{stats.max_adu} ADU</dd>
              </div>
              <div>
                <dt>Stars</dt>
                <dd>{stats.stars.length}</dd>
              </div>
            </>
          )}
          {brightest && (
            <div>
              <dt>Brightest HFD</dt>
              <dd>{brightest.hfd.toFixed(2)} px</dd>
            </div>
          )}
        </dl>
      )}
    </div>
  );
}
