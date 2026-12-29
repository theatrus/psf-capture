import { useEffect, useState } from 'react';
import { Download, RefreshCw } from 'lucide-react';
import { Link } from 'react-router-dom';
import { getTimings } from '../api/client';
import type { StepSummary, TimingReport } from '../api/types';
import { saveJSON } from '../download';
import { measured, stepNames } from '../format';

function Series({ row }: { row: StepSummary }) {
  const [count, setCount] = useState(10);
  const value = (v: number) => measured({ step: row.step, value: v });
  return (
    <details className="timing-row">
      <summary>
        <span>{stepNames[row.step]} <small>· {row.count} {row.count === 1 ? 'sample' : 'samples'}</small></span>
        <strong>{value(row.median)}</strong>
      </summary>
      <div className="timing-detail">
        <dl>
          <div><dt>Median</dt><dd>{value(row.median)}</dd></div>
          <div><dt title="Median absolute deviation">Spread</dt><dd>{row.mad == null ? '—' : value(row.mad)}</dd></div>
          <div><dt title="90th percentile">P90</dt><dd>{value(row.p90)}</dd></div>
        </dl>
        {row.count < 5 && <p className="muted">Few samples</p>}
        <ol aria-label={stepNames[row.step] + ' samples'}>
          {row.samples.slice(0, count).map(s => (
            <li key={s.seq}>
              <Link to={`/journal?entry=${s.seq}`}>#{s.seq}</Link>
              <time title={new Date(s.at_ms).toLocaleString()}>{new Date(s.at_ms).toLocaleTimeString()}</time>
              <span>{value(s.value)}</span>
            </li>
          ))}
        </ol>
        {count < row.count && <button type="button" onClick={() => setCount(n => n + 30)}>Show more</button>}
      </div>
    </details>
  );
}

export default function Timings({ setup, select }: {
  setup?: number;
  select: (setup?: number) => void;
}) {
  const [revision, refresh] = useState(0);
  const [report, setReport] = useState<TimingReport>();
  const [error, setError] = useState('');
  useEffect(() => {
    let current = true;
    getTimings(setup).then(
      r => { if (current) setReport(r); },
      e => { if (current) setError(e.message); },
    );
    return () => { current = false; };
  }, [setup, revision]);
  const reload = () => {
    setReport(undefined);
    setError('');
    refresh(n => n + 1);
  };
  const devices = new Set(report?.times.map(r => r.device));
  return (
    <section className="panel controls rig-check timings" aria-label="Timings">
      <div className="row">
        <h3>{report ? 'Timings' : error ? 'Unavailable' : 'Loading…'}</h3>
        <button type="button" disabled={!report && !error} onClick={reload}>
          <RefreshCw size={16} aria-hidden="true" />Refresh
        </button>
        {!!report?.times.length && (
          <button type="button" onClick={() => saveJSON('psf-timings-' + report.setup, report)}>
            <Download size={16} aria-hidden="true" />Save JSON
          </button>
        )}
      </div>
      {error && <p role="alert">{error}</p>}
      {report && (
        <>
          <div className="row">
            <p className="muted">{report.setup === report.current ? 'Current' : 'Earlier'} · #{report.setup}
              {report.through_ms != null && ' · ' + new Date(report.through_ms).toLocaleString()}</p>
            {report.earlier != null && <button type="button" onClick={() => select(report.earlier ?? undefined)}>Earlier</button>}
            {report.setup !== report.current && <button type="button" onClick={() => select()}>Current</button>}
          </div>
          {report.truncated && <p className="muted">Latest 2,048 events</p>}
          {!report.times.length && <p className="empty">No measurements yet</p>}
          <div className="timing-grid">
            {[...devices].map(device => (
              <section key={device} aria-label={device + ' timings'}>
                <h4>{device}</h4>
                {report.times.filter(r => r.device === device).map(row => <Series key={row.step} row={row} />)}
              </section>
            ))}
            {!!report.step_times.length && (
              <details className="timing-plan">
                <summary>Plan estimates</summary>
                <p className="muted">P90 · 5+ samples · Review only</p>
                {report.step_times.map(t => (
                  <div key={t.camera}>
                    <h4>{t.camera}</h4>
                    {([['Center', t.center_ms], ['Filter', t.filter_ms], ['Light overhead', t.capture_overhead_ms],
                      ['Dither', t.dither_ms]] as const).map(([name, ms]) => ms != null && (
                        <p key={name}>{name} · {ms} ms</p>
                    ))}
                  </div>
                ))}
              </details>
            )}
          </div>
        </>
      )}
    </section>
  );
}
