import { useEffect, useState } from 'react';
import { Download, RefreshCw } from 'lucide-react';
import { getReport } from '../api/client';
import type { RigReport } from '../api/types';
import { words } from '../format';

function download(report: RigReport) {
  const file = new Blob([JSON.stringify(report, null, 2) + '\n'], { type: 'application/json' });
  const url = URL.createObjectURL(file);
  const anchor = document.createElement('a');
  anchor.href = url;
  anchor.download = 'psf-rig-' + report.at_ms + '.json';
  anchor.click();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
}

/** An explicit record of one moment. The device cards keep updating below. */
export default function RigCheck() {
  const [report, setReport] = useState<RigReport>();
  const [error, setError] = useState<string>();
  const [revision, setRevision] = useState(0);
  useEffect(() => {
    let active = true;
    getReport().then(
      next => { if (active) setReport(next); },
      (e: unknown) => { if (active) setError(e instanceof Error ? e.message : String(e)); },
    );
    return () => { active = false; };
  }, [revision]);

  return (
    <section className="panel controls rig-check" aria-label="Rig check">
      <div className="row">
        <h3>{report ? new Date(report.at_ms).toLocaleTimeString() : error ? 'Unavailable' : 'Checking…'}</h3>
        <button type="button" disabled={!report && !error} onClick={() => {
          setReport(undefined);
          setError(undefined);
          setRevision(revision + 1);
        }}><RefreshCw size={16} aria-hidden="true" />Refresh</button>
        {report && <button type="button" onClick={() => download(report)}>
          <Download size={16} aria-hidden="true" />Save JSON
        </button>}
      </div>
      {error && <p role="alert" className="command-error">{error}</p>}
      {report && <>
        <p className="muted">Capture {report.version} · {report.os} {report.arch} · Guard {report.guard}</p>
        <dl className="frame-facts">
          <div><dt>Safety</dt><dd>{report.safety === 'unwatched' ? 'Unmonitored' : words(report.safety)}</dd></div>
          <div><dt>Site</dt><dd>{report.site_configured ? 'Set' : 'Unset'}</dd></div>
          <div><dt>Uploads left</dt><dd>{report.uploads_waiting}</dd></div>
        </dl>
        {!report.findings.length && <p>No issues found</p>}
        {report.findings.map(({ severity, subject, action }) => (
          <p key={subject + action} className={severity === 'blocked' ? 'command-error' : 'attention'}>
            <strong>{words(severity)} · {subject}</strong> — {action}
          </p>
        ))}
      </>}
    </section>
  );
}
