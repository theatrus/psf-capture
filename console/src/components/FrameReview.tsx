import { useEffect, useRef, useState, type ReactNode } from 'react';
import { useSearchParams } from 'react-router-dom';
import EquipmentHold from './EquipmentHold';
import { FileCheck, FileWarning, History, Radio, RotateCw, X } from 'lucide-react';
import { checkCapture, getCapture, listCaptures } from '../api/client';
import type { CaptureCheck, FileProblem, SavedCapture } from '../api/types';
import type { CaptureRow } from '../api/client';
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
  const [items, setItems] = useState<CaptureRow[]>([]);
  const [before, page] = useState<number>();
  const [more, setMore] = useState(false);
  const [error, setError] = useState('');
  const [loading, setLoading] = useState(true);
  useEffect(() => {
    const element = dialog.current!;
    if (element.showModal) element.showModal();
    else element.open = true;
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
        {items.map(({ seq, record, at_ms, device, uploaded_at_ms }) => {
          if (record.kind !== 'frame_saved') return null;
          const { frame, issued, file } = record;
          return (
            <li key={seq}>
              <button type="button" onClick={() => choose(issued)}>
                <strong>#{issued} · {frame ? [frame.object, frame.filter, words(frame.image_type), exposureTime(frame.exposure_seconds)].filter(Boolean).join(' · ') : file.split('/').pop()}</strong>
                <span>{device}{imageLabel(file)} · {new Date(frame?.started_at_ms ?? at_ms).toLocaleString()}</span>
                {uploaded_at_ms && <span>Guard · Uploaded {new Date(uploaded_at_ms).toLocaleString()}</span>}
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

type StarControls = { showStars: boolean; onShowStars: (value: boolean) => void };

// Mounted only while the camera has no live frame. Keep this separate from
// the operator's pinned History selection, which survives new exposures.
export function LastSaved({ camera, children, ...stars }: StarControls & { camera: string; children: ReactNode }) {
  const [id, setId] = useState<number>();
  const [failed, setFailed] = useState(false);
  useEffect(() => {
    let current = true;
    void listCaptures(camera, undefined, 1).then(entries => {
      const entry = entries?.[0];
      if (current && entry?.device === camera && entry.record?.kind === 'frame_saved') {
        setId(entry.record.issued);
      }
    }, () => { if (current) setFailed(true); });
    return () => { current = false; };
  }, [camera]);
  if (failed) return <p className="empty-frame">History unavailable</p>;
  if (id === undefined) return children;
  return <Saved id={id} latestFor={camera} {...stars} />;
}

function Saved({ id, latestFor, showStars, onShowStars }: StarControls & { id: number; latestFor?: string }) {
  const [capture, setCapture] = useState<SavedCapture>();
  const [error, setError] = useState('');
  const { devices } = useRig();
  useEffect(() => {
    let current = true;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const read = (attempt: number) => getCapture(id).then(data => {
      if (!current) return;
      if (latestFor && data.camera !== latestFor) {
        setError('Frame unavailable');
        return;
      }
      setCapture(data);
      if (!latestFor && attempt < 3 && (!data.analysis || (data.frame.image_type === 'light' && !data.solve))) {
        timer = setTimeout(() => void read(attempt + 1), 1000 * 2 ** attempt);
      }
    }, e => { if (current && !attempt) setError(e.message); });
    void read(0);
    return () => { current = false; clearTimeout(timer); };
  }, [id, latestFor]);
  if (error) return <p className="empty-frame command-error" role="alert">{error}</p>;
  if (!capture) return <p className="empty-frame">Loading…</p>;
  const { frame, analysis, solve, camera } = capture;
  const name = devices.find(d => d.id === camera)?.name ?? camera;
  const started = new Date(frame.started_at_ms);
  const caption = (
    <div className="review-caption">
      {latestFor ? <strong>Last saved</strong> : name}{imageLabel(frame.file)} ·{' '}
      {Number.isFinite(started.getTime())
        ? <time dateTime={started.toISOString()}>{started.toLocaleString()}</time>
        : 'Time unknown'}
      {capture.uploaded_at_ms && <> · Guard upload {new Date(capture.uploaded_at_ms).toLocaleString()}</>}
    </div>
  );
  return (
    <>
      <FrameViewer caption={caption} camera={camera} name={name} capture={id} run="" frame={frame} analysis={analysis}
        showStars={showStars} onShowStars={onShowStars} />
      <FrameDetails showStars={showStars} frame={frame} analysis={analysis} solve={solve} review />
    </>
  );
}

const problemLabels: Record<FileProblem, string> = {
  missing: 'File missing', changed: 'File changed', invalid: 'Invalid file', mismatch: 'Wrong frame', unavailable: 'Unavailable',
};

function FileStatus({ id }: { id: number }) {
  const [checking, setChecking] = useState(false);
  const [check, setCheck] = useState<CaptureCheck>();
  const [failed, setFailed] = useState(false);
  const read = async () => {
    setChecking(true);
    setFailed(false);
    setCheck(undefined);
    try {
      const reply = await checkCapture(id);
      if (reply.id === id) setCheck(reply);
      else setFailed(true);
    } catch {
      setFailed(true);
    } finally {
      setChecking(false);
    }
  };
  const result = check?.result;
  const verified = result?.status === 'verified';
  const issue = result?.status === 'failed' ? problemLabels[result.reason] : failed && 'Check failed';
  const Icon = checking ? RotateCw : issue ? FileWarning : FileCheck;
  const label = checking ? 'Checking…' : issue || (verified ? 'Verified' : 'Check file');
  return (
    <div className="review-file">
      <strong>Saved #{id}</strong>
      <button type="button" className={verified ? 'verified' : issue ? 'failed' : undefined}
        aria-live="polite" disabled={checking} onClick={() => void read()}
        title={check ? `Check again · ${new Date(check.checked_at_ms).toLocaleTimeString()} · SHA-256 ${check.receipt_sha256}` : 'Check saved file'}>
        <Icon size={15} aria-hidden="true" />
        {label}
      </button>
    </div>
  );
}

export default function FrameReview({ camera, children, showStars, onShowStars }: StarControls & {
  camera?: string;
  children: ReactNode;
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
        {reviewing && <FileStatus key={selected} id={selected} />}
        <EquipmentHold />
        {reviewing && <button type="button" className="primary" onClick={() => choose()}><Radio size={15} /> Live</button>}
        <button type="button" aria-label="Frame history" onClick={() => openHistory(true)}><History size={15} /> History</button>
      </div>
      {history && <HistoryList key={camera} camera={camera} choose={choose} close={() => openHistory(false)} />}
      {reviewing ? <Saved key={selected} id={selected} showStars={showStars} onShowStars={onShowStars} /> : children}
    </div>
  );
}
