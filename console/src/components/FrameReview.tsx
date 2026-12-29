import { useEffect, useRef, useState, type ReactNode } from 'react';
import { useSearchParams } from 'react-router-dom';
import EquipmentHold from './EquipmentHold';
import { History, Radio, X } from 'lucide-react';
import { getCapture, listCaptures } from '../api/client';
import type { JournalEntry, SavedCapture } from '../api/types';
import { exposureTime, words } from '../format';
import { useRig } from '../hooks/useRig';
import FrameDetails from './FrameDetails';
import FrameViewer from './FrameViewer';

function imageLabel(file: string | null) {
  if (file?.endsWith('.xisf')) return ' · XISF';
  if (file?.endsWith('.fits')) return ' · FITS';
  return '';
}

function HistoryList({ camera, choose, close }: {
  camera?: string;
  choose: (id: number) => void;
  close: () => void;
}) {
  const dialog = useRef<HTMLDialogElement>(null);
  const [items, setItems] = useState<JournalEntry[]>([]);
  const [before, page] = useState<number>();
  const [more, setMore] = useState(false);
  const [error, setError] = useState('');
  const [loading, setLoading] = useState(true);
  useEffect(() => {
    const element = dialog.current!;
    element.showModal?.();
    return () => element.close?.();
  }, []);
  useEffect(() => {
    let current = true;
    listCaptures(camera, before).then(entries => {
      if (!current) return;
      setItems(previous => before ? [...previous, ...entries] : entries);
      setMore(entries.length === 30);
      setLoading(false);
    }, e => { if (current) { setError(e.message); setLoading(false); } });
    return () => { current = false; };
  }, [camera, before]);

  return (
    <dialog ref={dialog} className="history-dialog" aria-label="Frame history" onCancel={close}>
      <div className="row split">
        <h2>Saved frames</h2>
        <button type="button" onClick={close} aria-label="Close history"><X size={17} /></button>
      </div>
      {!loading && !items.length && !error && <p className="empty">No saved frames</p>}
      {error && <p role="alert" className="command-error">{error}</p>}
      <ol>
        {items.map(({ seq, record, at_ms, device }) => {
          if (record.kind !== 'frame_saved') return null;
          const { frame, issued, file } = record;
          return (
            <li key={seq}>
              <button type="button" onClick={() => choose(issued)}>
                <strong>#{issued} · {frame ? [frame.object, frame.filter, words(frame.image_type), exposureTime(frame.exposure_seconds)].filter(Boolean).join(' · ') : file.split('/').pop()}</strong>
                <span>{device}{imageLabel(file)} · {new Date(frame?.started_at_ms ?? at_ms).toLocaleString()}</span>
                {frame?.guide_lost && <span className="command-error">Guide lost</span>}
                {frame?.mount_moved && <span className="command-error">Mount moved</span>}
              </button>
            </li>
          );
        })}
      </ol>
      {loading ? <p>Loading…</p> : more && !error && (
        <button type="button" onClick={() => { setLoading(true); page(items.at(-1)?.seq); }}>Older</button>
      )}
    </dialog>
  );
}

function Saved({ id, showStars, onShowStars }: {
  id: number;
  showStars: boolean;
  onShowStars: (value: boolean) => void;
}) {
  const [capture, setCapture] = useState<SavedCapture>();
  const [error, setError] = useState('');
  const { devices } = useRig();
  useEffect(() => {
    let current = true;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const read = (attempt: number) => getCapture(id).then(data => {
      if (!current) return;
      setCapture(data);
      if (attempt < 3 && (!data.analysis || (data.frame.image_type === 'light' && !data.solve))) {
        timer = setTimeout(() => void read(attempt + 1), 1000 * 2 ** attempt);
      }
    }, e => { if (current && !attempt) setError(e.message); });
    void read(0);
    return () => { current = false; clearTimeout(timer); };
  }, [id]);
  if (error) return <p className="empty-frame command-error" role="alert">{error}</p>;
  if (!capture) return <p className="empty-frame">Loading…</p>;
  const { frame, analysis, solve, camera } = capture;
  const name = devices.find(d => d.id === camera)?.name ?? camera;
  return (
    <>
      <div className="review-caption">{name}{imageLabel(frame.file)} · {new Date(frame.started_at_ms).toLocaleString()}</div>
      <FrameViewer camera={camera} name={name} capture={id} run="" frame={frame} analysis={analysis}
        showStars={showStars} onShowStars={onShowStars} />
      <FrameDetails showStars={showStars} frame={frame} analysis={analysis} solve={solve} review />
    </>
  );
}

export default function FrameReview({ camera, children, showStars, onShowStars }: {
  camera?: string;
  children: ReactNode;
  showStars: boolean;
  onShowStars: (value: boolean) => void;
}) {
  const [query, setQuery] = useSearchParams();
  const selected = Number(query.get('capture'));
  const reviewing = Number.isSafeInteger(selected) && selected > 0;
  const history = query.get('history') === '1';
  const openHistory = (open: boolean) => {
    const next = new URLSearchParams(query);
    if (open) next.set('history', '1');
    else next.delete('history');
    setQuery(next, { replace: true });
  };
  const choose = (id?: number) => {
    const next = new URLSearchParams(query);
    if (id) next.set('capture', String(id));
    else next.delete('capture');
    next.delete('history');
    setQuery(next, { replace: reviewing || history });
  };
  return (
    <div className={reviewing ? 'run-preview reviewing' : 'run-preview'}>
      <div className="review-tools">
        <EquipmentHold />
        {reviewing && <strong>Saved #{selected}</strong>}
        {reviewing && <button type="button" className="primary" onClick={() => choose()}><Radio size={15} /> Live</button>}
        <button type="button" aria-label="Frame history" onClick={() => openHistory(true)}><History size={15} /> History</button>
      </div>
      {history && <HistoryList key={camera} camera={camera} choose={choose} close={() => openHistory(false)} />}
      {reviewing ? <Saved key={selected} id={selected} showStars={showStars} onShowStars={onShowStars} /> : children}
    </div>
  );
}
