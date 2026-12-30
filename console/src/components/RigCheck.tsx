import { useEffect, useState } from 'react';
import { Download, RefreshCw } from 'lucide-react';
import { getReport } from '../api/client';
import type { EarthReport, RigReport } from '../api/types';
import { words } from '../format';
import { saveJSON } from '../download';

function Earth({ report }: { report: EarthReport }) {
  const label = {
    measured: 'Measured', predicted: 'Predicted', outside: 'Outside coverage',
    missing: 'No bulletin', invalid: 'Invalid file',
  }[report.quality];
  const day = (ms: number) => new Date(ms).toISOString().slice(0, 10);
  const sample = report.sample;
  const age = report.measured_ms == null ? null : Math.max(0, Math.floor((report.at_ms - report.measured_ms) / 86400000));
  return <details className="earth-check">
    <summary>Earth rotation · {sample ? label : 'UTC estimate'}</summary>
    {!sample && <p className={report.quality === 'missing' ? 'muted' : 'attention'}>{label}</p>}
    {sample && <dl className="frame-facts">
      <div><dt>UT1 − UTC</dt><dd>{sample.dut1_seconds.toFixed(6)} s</dd></div>
      <div><dt>Pole X</dt><dd>{sample.x_arcsec.toFixed(5)}″</dd></div>
      <div><dt>Pole Y</dt><dd>{sample.y_arcsec.toFixed(5)}″</dd></div>
    </dl>}
    {report.first_ms != null && report.last_ms != null && <p>
      USNO · {day(report.first_ms)} – {day(report.last_ms)} 00:00 UTC
    </p>}
    {age != null && <p>Last measurement · {age === 0 ? 'Today' : age + (age === 1 ? ' day ago' : ' days ago')}</p>}
    <p className="muted">Use the rig’s data folder. Restart to apply.</p>
    <code>psf-capture earth --update --data-dir &lt;folder&gt;</code>
  </details>;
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
        {report && <button type="button" onClick={() => saveJSON('psf-rig-' + report.at_ms, report)}>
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
        {report.earth && <Earth report={report.earth} />}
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
