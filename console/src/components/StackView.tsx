import { Image as ImageIcon, Layers } from 'lucide-react';
import { useEffect, useState, type ReactNode } from 'react';
import { getStack } from '../api/client';
import type { StackPreview } from '../api/types';
import { exposureTime } from '../format';

// Keep one request in flight. Fast runs can save several lights during
// registration. The next request will include those intervening frames.
export default function StackView({ id, camera, caption, single }: {
  id: number; camera: string; caption?: ReactNode; single: () => void;
}) {
  const [wanted, setWanted] = useState(id);
  const [attempt, retry] = useState(0);
  const [done, setDone] = useState<number>();
  const [stack, setStack] = useState<StackPreview>();
  const [error, setError] = useState('');
  if (done === wanted && id !== wanted) setWanted(id);
  useEffect(() => {
    const controller = new AbortController();
    const signal = controller.signal;
    void getStack(wanted, signal).then(data => {
      if (signal.aborted) return;
      if (data.id !== wanted || data.camera !== camera) throw Error('Stack unavailable');
      setStack(data);
      setError('');
      setDone(wanted);
    }).catch(e => {
      if (signal.aborted) return;
      // Keep the last successful preview for this camera and group.
      setError(e instanceof Error ? e.message : 'Stack unavailable');
      setDone(wanted);
    });
    return () => controller.abort();
  }, [camera, wanted, attempt]);
  const busy = id !== done;
  // A backward jump in History must never show a later exposure.
  const shown = stack && stack.id <= id ? stack : undefined;
  return (
    <section className="frame-viewer" aria-label="Stack preview">
      {caption}
      <div className="stack-image" aria-busy={busy}>
        {shown && <img src={'data:image/jpeg;base64,' + shown.jpeg} alt={`Stack of ${shown.accepted} ${shown.accepted === 1 ? 'light' : 'lights'}`} />}
        {busy && <span className="frame-note" role="status">Stacking…</span>}
        {!busy && error && <div className="stack-error">
          <span role="alert">{error}{shown && ` · Showing #${shown.id}`}</span>
          <button type="button" onClick={() => { setDone(undefined); retry(n => n + 1); }}>Retry</button>
        </div>}
      </div>
      <div className="stack-controls">
        <div className="stack-counts" role="status">
          <Layers size={16} aria-hidden="true" />
          {shown ? <>
            <strong>{shown.accepted} {shown.accepted === 1 ? 'light' : 'lights'}</strong>
            <span>{exposureTime(shown.exposure_seconds)}</span>
            {shown.filter && <span>{shown.filter}</span>}
            {shown.skipped > 0 && <span className="attention">
              {shown.skipped} skipped{!shown.latest_accepted && ' incl. latest'}
            </span>}
          </> : <strong>Stack</strong>}
        </div>
        <button type="button" onClick={single} title="Show single frame"><ImageIcon size={16} /> Single</button>
      </div>
    </section>
  );
}
