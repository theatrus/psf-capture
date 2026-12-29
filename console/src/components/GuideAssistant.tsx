import { useState } from 'react';
import { startAssistant } from '../api/client';
import type { DecBacklash, GuideAssistant, GuideSettings } from '../api/types';
import { guideDistance } from '../format';
import { useSend } from '../hooks/useSend';

export function AssistantForm({ settings, busy }: { settings: GuideSettings | null; busy: boolean }) {
  const [duration, setDuration] = useState('120');
  const [backlash, setBacklash] = useState(false);
  const { sending, error, send } = useSend();
  const seconds = Number(duration);
  const why = !settings?.scale_arcsec ? 'Enter guide scale' :
    !Number.isInteger(seconds) || seconds < 15 || seconds > 1800 ? 'Use 15–1800 seconds' :
    settings.seconds * 5 > seconds ? 'Allow five exposures' : null;
  return (
    <details className="panel assistant-form">
      <summary>Guiding Assistant</summary>
      <div className="controls">
        <p className="muted">Measure drift without corrections. Calibrate first.</p>
        <label className="guide-choice">Sample (s)
          <input type="number" min="15" max="1800" step="1" value={duration} inputMode="numeric"
            onChange={e => setDuration(e.target.value)} />
        </label>
        <label className="check">
          <input type="checkbox" checked={backlash} onChange={e => setBacklash(e.target.checked)} />
          Test backlash
        </label>
        {backlash && <p className="attention">Moves Dec north and south after sampling.</p>}
        {why ? <p className="attention">{why}</p> :
          seconds < 120 && <p className="muted">Use 120 s for recommendations.</p>}
        <button disabled={busy || !!why || sending} type="button"
          onClick={() => settings && !why && void send(() => startAssistant({
            settings, duration_seconds: seconds, backlash,
          }))}>{backlash ? 'Start test' : 'Measure drift'}</button>
        {error && <p role="alert" className="command-error">{error}</p>}
      </div>
    </details>
  );
}

function BacklashPlot({ result }: { result: DecBacklash }) {
  const { north, south } = result;
  if (!north.length || !south.length) return null;
  const all = [...north, ...south];
  const min = Math.min(...all);
  const span = Math.max(0.01, Math.max(...all) - min);
  const path = (start: number, end: number) => all.slice(start, end)
    .map((px, i) => `${6 + (start + i) * 288 / (all.length - 1)},${78 - 72 * (px - min) / span}`).join(' ');
  return (
    <div className="backlash-plot">
      <svg viewBox="0 0 300 84" role="img" aria-label="Dec travel by pulse">
        <polyline points={path(0, north.length + 1)} />
        <polyline points={path(north.length, all.length)} />
      </svg>
      <div className="star-title"><span>North · {north.length}</span>
        <span>{span.toFixed(1)} px</span><span>South · {south.length}</span></div>
    </div>
  );
}

export function AssistantReport({ test, scale, active }: { test: GuideAssistant; scale: number | null; active: boolean }) {
  const { samples, elapsed_seconds: elapsed, duration_seconds: duration, drift, recommendation, result } = test;
  const dist = (pixels: number) => guideDistance(pixels, scale);
  return (
    <section className="calibration-report assistant-report" aria-label="Guide test">
      <div className="star-title"><strong>Guide test</strong><span>{samples} {samples === 1 ? 'sample' : 'samples'} · {elapsed} s</span></div>
      {active && <progress max={duration} value={elapsed} aria-label="Drift sample" />}
      {active && test.direction && (
        <p className="attention">Pulse {test.pulses} · {test.direction} · {test.pulse_ms} ms</p>
      )}
      {drift && (
        <>
          <table>
            <thead><tr><th>Axis</th><th>Drift/min</th><th>Fast RMS</th></tr></thead>
            <tbody>
              <tr><th scope="row">RA</th><td>{dist(drift.ra_per_min)}</td><td>{dist(drift.ra_rms)}</td></tr>
              <tr><th scope="row">Dec</th><td>{dist(drift.dec_per_min)}</td><td>{dist(drift.dec_rms)}</td></tr>
            </tbody>
          </table>
          <p className="muted">SNR {drift.snr.toFixed(0)}
            {drift.polar_error_arcmin != null && elapsed >= 120 && ` · Polar estimate ${drift.polar_error_arcmin.toFixed(1)}′`}</p>
        </>
      )}
      {result && (
        <>
          <strong>Dec backlash</strong>
          {result.problem ? <p className="attention">{result.problem}</p> : (
            <p>{result.milliseconds} ± {Math.round(result.sigma_ms)} ms · {result.pixels.toFixed(2)} px</p>
          )}
          <BacklashPlot result={result} />
        </>
      )}
      {recommendation && (
        <>
          <strong>Suggested settings</strong>
          <dl className="frame-facts">
            <div><dt>Exposure</dt><dd>{recommendation.min_seconds.toFixed(1)}–{recommendation.max_seconds.toFixed(1)} s</dd></div>
            <div><dt>RA min</dt><dd>{recommendation.ra_min_move.toFixed(2)} px</dd></div>
            <div><dt>Dec min</dt><dd>{recommendation.dec_min_move.toFixed(2)} px</dd></div>
            {recommendation.backlash_ms != null && <div><dt>Compensation</dt><dd>{recommendation.backlash_ms} ms</dd></div>}
          </dl>
        </>
      )}
      {test.complete && elapsed < 120 && <p className="muted">Use 120 s for recommendations.</p>}
    </section>
  );
}
