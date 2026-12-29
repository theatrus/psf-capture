import { useEffect, useRef, useState } from 'react';
import { Link } from 'react-router-dom';
import { changeSurvey, previewSurvey } from '../api/client';
import type { DeviceSummary, PointingSurvey, SurveyPoint, SurveyStats } from '../api/types';
import { saveJSON } from '../download';
import { hms, surveyActive, surveyStatus } from '../format';
import { useMayOperate, useRig } from '../hooks/useRig';
import { useSend } from '../hooks/useSend';
import { useTrackingBlock } from '../hooks/useTrackingBlock';
import { mostEquipped } from '../rig';

const seconds = (n: number) => n.toFixed(1) + '″';
const offset = (west: number, north: number) =>
  `${seconds(Math.abs(west))} ${west < 0 ? 'E' : 'W'} · ${seconds(Math.abs(north))} ${north < 0 ? 'S' : 'N'}`;

export function StopSurvey({ id }: { id: string }) {
  const { sending, send, error } = useSend();
  return <>
    <button type="button" className="danger" disabled={sending}
      onClick={() => void send(() => changeSurvey({ action: 'stop', id }))}>Stop survey</button>
    {error && <p role="alert" className="command-error">{error}</p>}
  </>;
}

function Position({ p, n, active }: { p: SurveyPoint; n: number; active: boolean }) {
  const s = p.sample;
  const problem = p.blocked ?? p.problem;
  return <details className="survey-point" aria-current={active ? 'step' : undefined}>
    <summary>
      <span>{n}</span><span>{p.azimuth.toFixed(0)}°</span><span>{p.altitude.toFixed(0)}°</span>
      <strong className={problem ? 'attention' : ''}>{s ? seconds(s.separation_arcsec)
        : p.blocked ? 'Skip' : p.problem ? 'Miss' : active ? 'Now' : '—'}</strong>
    </summary>
    <div>
      <span>RA {hms(p.ra_hours, 1)} · Dec {p.dec_degrees}°</span>
      {problem && <span className="attention">{problem}</span>}
      {s && <>
        <span>{offset(s.west_arcsec, s.north_arcsec)}</span>
        <span>{s.solution.matched_stars} stars · {seconds(s.solution.rms_arcsec)} RMS</span>
      </>}
    </div>
  </details>;
}

/** Same apparent coordinate grid as the mount, north up. The middle
 * slew row runs in reverse. A selected position stays put during updates. */
function Fields({ report }: { report: PointingSurvey }) {
  const [pinned, setPinned] = useState<number>();
  const active = 'point' in report.stage ? report.stage.point - 1 : -1;
  const first = report.points.findIndex(p => p.blocked);
  const chosen = pinned ?? (active >= 0 ? active : Math.max(0, first));
  const field = report.points[chosen];
  const sample = field?.sample;
  const hours = (ra: number) => hms(ra).replace(/h (\d+)m .*/, ':$1');
  if (report.points.length !== 12) return null;
  return <div className="survey-fields">
    <div className="survey-map" role="group" aria-label="Survey fields">
      <small>Dec</small>
      {report.points.slice(0,4).map((p,i) => <small key={i}>{hours(p.ra_hours)}</small>)}
      {[8,4,0].map(row => <div key={row}>
        <small>{report.points[row].dec_degrees}°</small>
        {[0,1,2,3].map(col => {
          const index = row + (row === 4 ? 3 - col : col);
          const p = report.points[index];
          const text = p.blocked ? 'Skip' : p.problem ? 'Miss' : p.sample ? seconds(p.sample.separation_arcsec)
            : index === active ? 'Now' : p.altitude.toFixed(0) + '°';
          return <button type="button" key={col} aria-label={`Field ${index+1} · ${text}`}
            aria-current={index === active ? 'step' : undefined} aria-pressed={index === chosen}
            className={p.blocked || p.problem ? 'attention' : p.sample ? 'solved' : ''}
            onClick={() => setPinned(pinned === index ? undefined : index)}>
            <small>{index+1}</small><strong>{text}</strong>
          </button>;
        })}
      </div>)}
    </div>
    <div className="field-reading">
      <strong>#{chosen+1} · Az {field.azimuth.toFixed(1)}° · Alt {field.altitude.toFixed(1)}°</strong>
      <span>RA {hms(field.ra_hours,1)} · Dec {field.dec_degrees}°</span>
      {(field.blocked || field.problem) && <span className="attention">{field.blocked ?? field.problem}</span>}
      {sample && <span>{sample.solution.matched_stars} stars · {offset(sample.west_arcsec, sample.north_arcsec)}</span>}
    </div>
  </div>;
}

export function SurveyProgress({ report }: { report: PointingSurvey }) {
  return <aside className="run-sidebar panel" aria-label="Pointing survey">
    <h3>Pointing survey</h3>
    <Fields report={report} />
    {report.stats && <Stats stats={report.stats} />}
  </aside>;
}

function Grid({ report }: { report: PointingSurvey }) {
  const i = 'point' in report.stage ? report.stage.point : 0;
  return <div className="survey-grid">
    <div className="survey-heading"><span>#</span><span>Az</span><span>Alt</span><span>Error</span></div>
    {report.points.map((p, j) => <Position key={j} p={p} n={j + 1} active={i === j + 1} />)}
  </div>;
}

function Stats({ stats: s }: { stats: SurveyStats }) {
  const fit = s.fit;
  return <dl className="survey-stats">
    <div><dt>Solved</dt><dd>{s.used}</dd></div>
    <div><dt>RMS</dt><dd>{seconds(s.rms_arcsec)}</dd></div>
    <div><dt>Median</dt><dd>{seconds(s.median_arcsec)}</dd></div>
    <div><dt>Worst</dt><dd>{seconds(s.worst_arcsec)}</dd></div>
    <div className="survey-wide"><dt>Mean offset</dt><dd>{offset(s.mean_west_arcsec, s.mean_north_arcsec)}</dd></div>
    {fit && <>
      <div><dt>Cone estimate</dt><dd>{seconds(fit.cone_arcsec)} ± {seconds(fit.cone_sigma_arcsec)}</dd></div>
      <div><dt>Polar estimate</dt><dd>{seconds(fit.polar_arcsec)} ± {seconds(fit.polar_sigma_arcsec)}</dd></div>
    </>}
  </dl>;
}

function Review({ report }: { report: PointingSurvey }) {
  const { now, next } = surveyStatus(report);
  const active = surveyActive(report);
  return <div className="polar">
    <div className="polar-status">
      <strong role="status">{now}{active && <> · Next {next}</>}</strong>
      {!active && <button type="button" onClick={() => saveJSON('survey-' + report.started_at_ms, report)}>Export</button>}
    </div>
    {report.stage.stage === 'failed' && <p className="command-error" role="alert">{report.stage.reason}</p>}
    {report.started_at_ms && <small>{new Date(report.started_at_ms).toLocaleString()} · {report.request.seconds} s</small>}
    {report.stats && <Stats stats={report.stats} />}
    {active ? <Fields report={report} /> : <Grid report={report} />}
    <small>No sync · No return</small>
  </div>;
}

function Setup({ cameras }: { cameras: DeviceSummary[] }) {
  const { siteConfigured, survey } = useRig();
  const [id, setId] = useState(survey?.request.camera ?? '');
  const [exposure, setExposure] = useState(String(survey?.request.seconds ?? 2));
  const camera = cameras.find(c => c.id === id) ?? mostEquipped(cameras);
  const blocked = useTrackingBlock(camera);
  const [grid, setGrid] = useState<PointingSurvey>();
  const [expired, setExpired] = useState(false);
  const { sending, send, error, clear } = useSend();
  const reset = () => { clear(); setGrid(undefined); };
  const valid = +exposure >= 0.1 && +exposure <= 30;
  const ready = grid && !expired && grid.request.camera === camera.id && grid.request.seconds === +exposure;
  useEffect(() => {
    if (!grid) return;
    const timer = window.setTimeout(() => setExpired(true), grid.expires_at_ms - grid.previewed_at_ms);
    return () => window.clearTimeout(timer);
  }, [grid]);
  if (!siteConfigured) return <Link to="/setup">Set site</Link>;
  return <div className="polar">
    <form aria-label="Survey settings" className="polar-form" onSubmit={e => {
      e.preventDefault();
      if (blocked || sending || !valid) return;
      reset();
      void send(async () => {
        const report = await previewSurvey({ camera: camera.id, seconds: +exposure });
        setExpired(false);
        setGrid(report);
      });
    }}>
      <div className="row">
        {cameras.length > 1 && <label className="polar-camera">Camera
          <select value={camera.id} disabled={sending} onChange={e => { reset(); setId(e.target.value); }}>
            {cameras.map(c => <option key={c.id} value={c.id}>{c.name}</option>)}
          </select>
        </label>}
        <label>Exposure (s)
          <input type="number" inputMode="decimal" min={0.1} max={30} step="any" value={exposure} disabled={sending}
            onChange={e => { reset(); setExposure(e.target.value); }} />
        </label>
      </div>
      <div className="polar-status">
        <span>{blocked ?? (!valid ? 'Check exposure' : ready ? surveyStatus(grid).now : expired && grid ? 'Preview expired' : '12 positions')}</span>
        <button className={ready ? '' : 'primary'} disabled={sending || !valid || !!blocked}>Preview grid</button>
      </div>
    </form>
    {error && <p role="alert" className="command-error">{error}</p>}
    {ready && <>
      <Fields key={grid.id} report={grid} />
      <div className="polar-status">
        <span>No sync · No return</span>
        <button type="button" className="primary" disabled={sending || !!blocked || !grid.points.some(p => !p.blocked)}
          onClick={() => void send(() => changeSurvey({ action: 'start', id: grid.id }))}>Start survey</button>
      </div>
    </>}
  </div>;
}

export function Survey({ cameras }: { cameras: DeviceSummary[] }) {
  const { survey, devices } = useRig();
  const supported = cameras.filter(c => devices.some(d => d.class === 'mount' && c.looks_through.includes(d.id)
    && (d.state?.class !== 'mount' || d.state.controls?.abort !== false)));
  const mayOperate = useMayOperate();
  const active = surveyActive(survey);
  const section = useRef<HTMLElement>(null);
  const run = active?.id;
  useEffect(() => {
    if (run) section.current?.scrollIntoView?.({ block: 'start' });
  }, [run]);
  if (active) return <section ref={section} className="panel controls polar survey-active" aria-label="Pointing survey">
    <div className="polar-status survey-controls">
      <h3>Pointing survey</h3>
      {mayOperate && <StopSurvey id={active.id} />}
    </div>
    <Review report={active} />
  </section>;
  if ((!mayOperate || !supported.length) && !survey) return null;
  return <details key={survey?.id ?? 'new'} className="panel controls" open={!!survey}>
    <summary>Pointing survey</summary>
    <div className="polar">
      {survey && <Review report={survey} />}
      {mayOperate && !!supported.length && (survey ? <details><summary>New survey</summary>
        <Setup cameras={supported} />
      </details> : <Setup cameras={supported} />)}
    </div>
  </details>;
}
