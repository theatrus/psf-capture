import { useEffect, useRef, useState } from 'react';
import { Aperture } from 'lucide-react';
import { guideView } from '../api/client';
import type { DeviceSummary, GuideStar, GuideView, Guiding, StarSource } from '../api/types';
import { useRig } from '../hooks/useRig';

const labels: Record<StarSource, string> = {
  candidate: 'Candidate', locked: 'Locked', calibrating: 'Calibrating', lost: 'Star lost',
  paused: 'Focus hold', waiting: 'Acquiring', last: 'Last guide',
};

// At most one image in flight per viewer. Skip intermediate frames if a
// link is slow. A new camera, session or loss of lock retires the old view.
function useGuideView(camera: string, version: string) {
  const [view, setView] = useState<GuideView>();
  const [failure, setFailure] = useState('');
  const [waiting, setWaiting] = useState(false);
  const refresh = useRef<() => void>(() => {});
  useEffect(() => {
    const controller = new AbortController();
    const { signal } = controller;
    let reading = false;
    let again = false;
    let previous = 0;
    refresh.current = () => {
      if (reading) { again = true; return; }
      reading = true;
      const read = async () => {
        do {
          again = false;
          // The daemon bounds rendering. A dropped HTTP reply must also
          // release the viewer so it can request a newer frame.
          const request = new AbortController();
          const cancel = () => request.abort();
          signal.addEventListener('abort', cancel, { once: true });
          const deadline = window.setTimeout(cancel, 60_000);
          const slow = window.setTimeout(() => {
            if (!signal.aborted) {
              setFailure('Preview delayed');
              setWaiting(true);
            }
          }, 2000);
          try {
            const next = await guideView(camera, request.signal);
            if (signal.aborted) return;
            if (next.camera !== camera || next.frame.sequence < previous) throw Error('Preview unavailable');
            previous = next.frame.sequence;
            setView(next);
            setFailure('');
          } catch (e) {
            if (!signal.aborted) {
              const message = e instanceof Error ? e.message : 'Preview unavailable';
              setFailure(request.signal.aborted || /timed out|did not finish within/i.test(message)
                ? 'Preview timed out' : message);
            }
          } finally {
            signal.removeEventListener('abort', cancel);
            window.clearTimeout(deadline);
            window.clearTimeout(slow);
            if (!signal.aborted) setWaiting(false);
          }
        } while (again && !signal.aborted);
        reading = false;
      };
      void read();
    };
    return () => controller.abort();
  }, [camera]);
  useEffect(() => { refresh.current(); }, [camera, version]);
  return { view, failure, waiting, retry: () => { setWaiting(true); refresh.current(); } };
}

function Profile({ star }: { star: GuideStar }) {
  const low = Math.min(...star.profile);
  const high = Math.max(...star.profile);
  const width = Math.max(1, star.profile.length - 1);
  const center = ((star.x - star.left) / width) * 200;
  const points = star.profile.map((v, i) =>
    `${i * 200 / width},${66 - (v - low) * 61 / Math.max(1, high - low)}`).join(' ');
  return (
    <div className="star-detail">
      <div className="star-crop">
        <img alt="Guide star" src={`data:image/png;base64,${star.crop}`} />
      </div>
      <div className="star-profile">
        <div><strong>Raw profile</strong><span>{high.toLocaleString()} ADU</span></div>
        <svg viewBox="0 0 200 70" preserveAspectRatio="none" role="img" aria-label="Star brightness">
          <path d="M0 66H200 M0 35H200 M0 5H200" stroke="var(--color-border-primary)" />
          <path d={`M${center} 0V70`} stroke="currentColor" strokeDasharray="3 3" />
          <polyline points={points} stroke="var(--color-primary)" strokeWidth="2" fill="none" vectorEffect="non-scaling-stroke" />
        </svg>
        <div><span>{star.profile.length} px</span><span>{low.toLocaleString()} ADU</span></div>
      </div>
      <dl className="star-facts">
        <div><dt>SNR</dt><dd>{star.snr.toFixed(1)}</dd></div>
        <div><dt>HFD</dt><dd>{star.hfd.toFixed(2)} px</dd></div>
        <div><dt>Peak (ADU)</dt><dd>{star.peak.toLocaleString()}</dd></div>
        <div><dt>Mass (ADU)</dt><dd>{Math.round(star.mass).toLocaleString()}</dd></div>
      </dl>
    </div>
  );
}

function Image({ camera, version }: { camera: string; version: string }) {
  const { view, failure, waiting, retry } = useGuideView(camera, version);
  const problem = failure && <div className="guide-failure">
    <span role="status">{failure}</span>
    <button type="button" onClick={retry} disabled={waiting}>Retry</button>
  </div>;
  if (!view) return <div className="star-empty">{problem || 'Loading…'}</div>;
  const { frame, source, star } = view;
  return (
    <>
      <div className="star-title">
        {failure ? <strong className="attention">Last frame</strong> : (
          <strong className={source === 'lost' || star?.saturated ? 'attention' : ''}>
            {source === 'candidate' && !star ? 'No star' : labels[source]}{star?.saturated && ' · Saturated'}
          </strong>
        )}
        <span>#{frame.sequence} · {frame.exposure_seconds} s · {new Date(frame.started_at_ms).toLocaleTimeString()}</span>
      </div>
      <div className="star-display">
        {problem}
        <div className="guide-view" style={{ width: `min(100%, ${40 * frame.width / frame.height}dvh)` }}>
          <img src={`data:image/jpeg;base64,${view.image}`} alt={`Guide frame #${frame.sequence}`}
            width={frame.width} height={frame.height} />
          {star && <span aria-hidden="true" className="guide-mark" style={{
            left: `${(star.x + 0.5) * 100 / frame.width}%`, top: `${(star.y + 0.5) * 100 / frame.height}%`,
          }} />}
        </div>
      </div>
      {star && (
        <>
          <div className="star-title"><strong>Guide star</strong>
            <span>X {star.x.toFixed(1)} · Y {star.y.toFixed(1)} px</span>
          </div>
          <Profile star={star} />
        </>
      )}
    </>
  );
}

export default function GuideFrame({ camera, guiding }: { camera: DeviceSummary; guiding?: Guiding }) {
  const { link, run, guideDarks } = useRig();
  const stack = guideDarks.job?.active && guideDarks.job.camera === camera.id ? guideDarks.job : null;
  const frame = camera.state?.class === 'camera' ? camera.state.last_frame : null;
  const stage = guiding?.stage.stage;
  const step = guiding?.steps.at(-1)?.frame;
  const state = guiding?.lost_since_ms != null ? 'lost' : stage === 'focusing' ? 'paused' : 'view';
  const version = stage === 'guiding' && step ? `step-${step}` :
    `${frame?.sequence}-${stage}-${step}-${guiding?.stage.stage === 'calibrating' ? guiding.stage.step : ''}`;
  const available = frame?.image_type === 'light' || frame?.image_type === 'guide';
  const offline = camera.connection.state !== 'connected' || link !== 'live';
  return (
    <section className="panel star-panel" aria-label="Guide frame">
      {offline || !available || stack ? (
        <div className="star-empty">
          <Aperture size={30} aria-hidden="true" />
          <p>{offline ? 'Camera offline' : stack ? `Darks · ${stack.done} of ${stack.total}` : guiding ? 'Acquiring' : 'Start Loop to inspect a star.'}</p>
        </div>
      ) : (
        <Image key={`${run}-${camera.id}-${guiding?.started_at_ms}-${state}`} camera={camera.id} version={version} />
      )}
    </section>
  );
}
