import { useEffect, useRef, useState } from 'react';
import { Link } from 'react-router-dom';
import { changeSurvey, previewSurvey, reviewSurvey } from '../api/client';
import type { DeviceSummary, PointingSurvey, SurveyPoint, SurveyReview, SurveyStats } from '../api/types';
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
  const r = s?.reference;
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
      {p.path && <span>Route {p.path.lowest_deg.toFixed(1)}–{p.path.highest_deg.toFixed(1)}°</span>}
      {s && r && <>
        <span>Mount {hms(r.mount_ra_hours, 1)} · {r.mount_dec_degrees.toFixed(4)}°</span>
        <span>Sky {hms(r.apparent_ra_hours, 1)} · {r.apparent_dec_degrees.toFixed(4)}°</span>
        <span>{new Date(s.midpoint_ms).toISOString().slice(11,23)} UTC · {r.pier_side ?? 'Unknown'} pier</span>
        <span>LST {hms(r.sidereal_hours, 1)}</span>
      </>}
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

function Model({ report, review, change }: {
  report: PointingSurvey; review: SurveyReview; change: (next: SurveyReview) => void;
}) {
  const { sending, send, error } = useSend();
  const { candidate: c, excluded, issues } = review;
  const rig = report.equipment;
  const refit = (fields: number[]) => void send(async () => change(await reviewSurvey(report.id, fields)));
  return <details className="survey-model">
    <summary>Model check</summary>
    <div>
      <strong>{rig?.mount_model ?? rig?.mount_name ?? report.mount}</strong>
      <span>{rig?.camera_model ?? rig?.camera_name ?? report.request.camera} · {report.pier_side ?? 'Unknown'} pier</span>
      <small>{rig?.mount_backend === 'simulator' ? 'Simulated mount' : 'Offline fit'} · No mount changes</small>
      {c && <>
        <dl className="survey-stats">
          <div><dt>Before</dt><dd>{seconds(c.raw_rms_arcsec)} RMS</dd></div>
          <div><dt>Predicted</dt><dd>{seconds(c.test_rms_arcsec)} RMS</dd></div>
          <div><dt>Hour span</dt><dd>{c.ha_span_hours.toFixed(1)} h</dd></div>
          <div><dt>Dec span</dt><dd>{c.dec_span_degrees.toFixed(1)}°</dd></div>
        </dl>
        <small>Each test omits one field. Review above {seconds(c.threshold_arcsec)}.</small>
      </>}
      {issues.length > 0 && <span role="status" className="attention">{issues.join(' · ')}</span>}
      <div className="row">
        <strong>{review.used.length} used · {excluded.length} excluded</strong>
        {!!excluded.length && <button type="button" disabled={sending} onClick={() => refit([])}>Reset fit</button>}
      </div>
      {error && <span className="command-error" role="alert">{error}</span>}
      <div className="model-fields" role="group" aria-label="Model fields">
        <div><small>Field</small><small>Before</small><small>Test</small></div>
        {report.points.map((p, i) => {
          const field = i + 1;
          const test = c?.predictions.find(t => t.field === field);
          const out = excluded.includes(field);
          const verb = out ? 'Restore' : 'Exclude';
          return <div key={field} className={test?.outlier ? 'attention' : ''}>
            <span>#{field}</span>
            {test ? <>
              <span>{seconds(test.error_arcsec)}</span>
              <strong>{seconds(test.residual_arcsec)}{test.outlier && <small> Review</small>}</strong>
            </> : <span className="model-skip">{out ? 'Excluded' : p.blocked ? 'Skip' : p.problem ? 'Miss' : 'No test'}</span>}
            {p.sample && <button type="button" aria-label={verb + ' field ' + field} disabled={sending}
              onClick={() => refit(out ? excluded.filter(n => n !== field) : [...excluded, field])}>{verb}</button>}
          </div>;
        })}
      </div>
    </div>
  </details>;
}

function Interruption({ report }: { report: PointingSurvey }) {
  const last = report.interrupted;
  if (!last || !('point' in last.stage)) return null;
  const n = last.stage.point;
  const p = report.points[n - 1];
  const step = p?.sample ? 'Solved' : p?.problem ? 'Missed' : last.stage.stage === 'solving' ? 'Solve' : 'Slew';
  return <span className="attention">Last seen · {step} #{n} · {new Date(last.at_ms).toLocaleString()}</span>;
}

function Review({ report }: { report: PointingSurvey }) {
  const [refit, setRefit] = useState<SurveyReview>();
  const review = refit ?? report.review;
  const { now, next } = surveyStatus(report);
  const active = surveyActive(report);
  return <div className="polar">
    <div className="polar-status">
      <strong role="status">{now}{active && <> · Next {next}</>}</strong>
      {!active && <button type="button" onClick={() => saveJSON('survey-' + report.started_at_ms, { ...report, review })}>Export</button>}
    </div>
    <Interruption report={report} />
    {report.stage.stage === 'failed' && <p className="command-error" role="alert">{report.stage.reason}</p>}
    {report.started_at_ms && <small>{new Date(report.started_at_ms).toLocaleString()} · {report.request.seconds} s</small>}
    {report.stats && <Stats stats={report.stats} />}
    {!active && review && <Model report={report} review={review} change={setRefit} />}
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
      {survey && <Review key={survey.id} report={survey} />}
      {mayOperate && !!supported.length && (survey ? <details><summary>New survey</summary>
        <Setup cameras={supported} />
      </details> : <Setup cameras={supported} />)}
    </div>
  </details>;
}
