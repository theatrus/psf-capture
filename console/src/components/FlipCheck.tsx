import { useState } from 'react';
import { Link } from 'react-router-dom';
import { rehearseFlip } from '../api/client';
import type { CenterOn, FlipReport } from '../api/types';
import { flipBusy, flipDraft, flipHeld, flipOf } from '../flip';
import { angle, dms, duration, guideEnded, hms } from '../format';
import { useMayOperate, useRig } from '../hooks/useRig';
import { useSend } from '../hooks/useSend';
import { FlipRecovery } from './FlipFields';

const stages = {
  preview: 'Review', centering: 'Centering', guiding: 'Settling', focusing: 'Focusing',
  failed: 'Failed', passed: 'Passed', stopped: 'Stopped',
};

export function FlipCheck({ camera, on }: { camera: string; on: CenterOn | null }) {
  const { exposureRuns, guiding, triggers } = useRig();
  const run = exposureRuns.find((r) => r.request.camera === camera);
  const last = run?.request.flip;
  const [draft, setDraft] = useState(() => ({ ...flipDraft(last, true), at: String(last?.at_minutes ?? 0), trackUntil: '' }));
  const guide = guiding && !guideEnded(guiding.stage) ? guiding.request.settings : null;
  const guideSettings = guide ?? run?.request.guide?.settings ?? guiding?.request.settings;
  const [restore, setRestore] = useState(!!run?.request.guide);
  const [preview, setPreview] = useState<{ key: string; report: FlipReport }>();
  const { sending, error, send } = useSend();
  const flip = flipOf(draft);
  const settings = guide ?? (restore ? guideSettings ?? null : null);
  const request = on && flip ? { camera, on, flip, guide: settings } : null;
  const key = JSON.stringify(request);
  const plan = preview?.key === key ? preview.report : null;
  const missingFocus = draft.refocus && !triggers.some((t) => t.request.camera === camera);
  const check = () => {
    if (!request) return;
    setPreview(undefined);
    void send(async () => setPreview({ key, report: await rehearseFlip({ action: 'preview', request }) }));
  };
  return (
    <details className="panel controls flip-check">
      <summary>Flip check</summary>
      <div className="row">
        <label>
          Flip delay (min)
          <input type="number" min={0} max={120} step="any" value={draft.at}
            onChange={(e) => setDraft({ ...draft, at: e.target.value })} />
        </label>
        {guideSettings && (
          <label className="check">
            <input type="checkbox" checked={!!settings} disabled={!!guide} onChange={(e) => setRestore(e.target.checked)} />
            Restore guiding
          </label>
        )}
      </div>
      <FlipRecovery draft={draft} onChange={setDraft} />
      {missingFocus && <Link to="/focus">Save AF settings</Link>}
      {plan && (
        <div className="flip-plan" role="status">
          <strong>{plan.mount} · {plan.from} → {plan.from === 'east' ? 'west' : 'east'}</strong>
          <span>{plan.request.on.name || hms(plan.request.on.ra_hours) + ' ' + dms(plan.request.on.dec_degrees)}</span>
          <span>{['Slew', 'Solve', plan.request.guide && 'Settle', plan.request.flip.refocus && 'AF'].filter(Boolean).join(' → ')}</span>
          <span>On failure · {plan.request.flip.park_on_failure ? 'Park' : 'Stop tracking'}</span>
        </div>
      )}
      <div className="row">
        <button type="button" onClick={check} disabled={sending || !request || missingFocus}>Check flip</button>
        {plan && (
          <button type="button" className="primary" disabled={sending || missingFocus}
            onClick={() => void send(async () => {
              setPreview(undefined);
              await rehearseFlip({ action: 'start', request: plan.request, expected_side: plan.from });
            })}>Flip now</button>
        )}
      </div>
      {error && <p className="command-error" role="alert">{error}</p>}
    </details>
  );
}

export function FlipResult({ report, compact = false }: { report: FlipReport; compact?: boolean }) {
  const mayOperate = useMayOperate();
  const { sending, error, send } = useSend();
  const busy = flipBusy(report);
  const held = flipHeld(report);
  const act = (action: 'stop' | 'acknowledge') =>
    void send(() => rehearseFlip({ action, started_at_ms: report.started_at_ms }));
  if (compact && !busy && !held) return null;
  const elapsed = (to: number, from = report.started_at_ms) => duration((to - from) / 1000);
  return (
    <section className={`panel controls flip-result${held ? ' held' : ''}`} aria-label="Flip result">
      <div className="row">
        <strong role="status">Flip · {report.acknowledged ? 'Reviewed' : stages[report.stage]}</strong>
        {busy && mayOperate && <button type="button" className="danger" disabled={sending} onClick={() => act('stop')}>Stop flip</button>}
        {compact && <Link to="/mount">View mount</Link>}
      </div>
      {!compact && (
        <div className="flip-plan">
          <span>{report.from} → {report.to ?? '…'}{report.off_arcsec !== null && ` · ${angle(report.off_arcsec)}`}</span>
          <span>{[
            report.centered_at_ms && 'Center ' + elapsed(report.centered_at_ms),
            report.settled_at_ms && 'Guide ' + elapsed(report.settled_at_ms, report.centered_at_ms ?? undefined),
            report.focused_at_ms && 'AF ' + elapsed(report.focused_at_ms, report.settled_at_ms ?? report.centered_at_ms ?? undefined),
            report.finished_at_ms && 'Total ' + elapsed(report.finished_at_ms),
          ].filter(Boolean).join(' · ')}</span>
        </div>
      )}
      {report.reason && <p className={held ? 'attention' : 'muted'}>{report.reason}</p>}
      {held && !compact && mayOperate && (
        <div className="row">
          <strong>Lights held</strong>
          <button type="button" disabled={sending} onClick={() => act('acknowledge')}>Mount checked</button>
        </div>
      )}
      {error && <p className="command-error" role="alert">{error}</p>}
    </section>
  );
}
