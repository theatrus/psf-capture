import { useState } from 'react';
import type { CenterOn, RefractionReport, SightLine } from '../api/types';
import { estimateRefraction } from '../api/client';
import { useRig } from '../hooks/useRig';
import { useSend } from '../hooks/useSend';

const defaults = { pressure: '', temperature: '', humidity: '50', wavelength: '550', altitude: '' };

/** Separate from the slew form so Enter cannot move the mount. */
export default function Refraction({ on }: { on: CenterOn | null }) {
  const { siteConfigured } = useRig();
  const { sending, send, error } = useSend();
  const [input, setInput] = useState(defaults);
  const [useAltitude, setAltitude] = useState<boolean>();
  const [last, setLast] = useState<{ key: string; report?: RefractionReport }>();
  const manual = useAltitude ?? !(on && siteConfigured);
  const field: SightLine | null = manual
    ? { source: 'altitude', degrees: Number(input.altitude) }
    : on && siteConfigured ? { source: 'target', on } : null;
  const conditions = {
    pressure_hpa: Number(input.pressure), temperature_c: Number(input.temperature),
    humidity_percent: Number(input.humidity), wavelength_nm: Number(input.wavelength),
  };
  const key = JSON.stringify({ input, field });
  const current = last?.key === key;
  const report = current ? last.report : null;
  const number = (id: keyof typeof input, title: string, min: number, max: number) => (
    <label>{title}
      <input type="number" inputMode={min < 0 ? undefined : 'decimal'} required step="any"
        min={min} max={max} value={input[id]} onChange={e => setInput({ ...input, [id]: e.target.value })} />
    </label>
  );
  const source = report?.orientation;
  const basis = source === 'predicted' ? 'Predicted' : source === 'measured' ? 'Measured' : 'UTC estimate';
  return <details className="panel atmosphere">
    <summary>Refraction</summary>
    <form aria-label="Refraction" className="controls" onSubmit={event => {
      event.preventDefault();
      if (sending || !field) return;
      setLast({ key });
      void send(async () => {
        const result = await estimateRefraction({ field, conditions });
        setLast({ key, report: result });
      });
    }}>
      <div className="air-fields">
        <label>Check
          <select value={manual ? 'altitude' : 'target'} onChange={e => setAltitude(e.target.value === 'altitude')}>
            <option value="target" disabled={!siteConfigured || !on}>Target</option>
            <option value="altitude">Altitude</option>
          </select>
        </label>
        {manual ? number('altitude', 'Altitude (°)', 5, 90)
          : <p className="muted">{on?.name || (field ? 'Selected coordinates' : 'Choose a target')}</p>}
      </div>
      <fieldset>
        <legend>Manual conditions</legend>
        <div className="air-fields">
          {number('pressure', 'Pressure (hPa)', 0, 1100)}
          {number('temperature', 'Air (°C)', -80, 60)}
          {number('humidity', 'Humidity (%)', 0, 100)}
          {number('wavelength', 'Wavelength (nm)', 300, 2500)}
        </div>
      </fieldset>
      <div className="row">
        <button type="submit" disabled={!field || sending}>Estimate</button>
        <span className="muted">Use local pressure.</span>
      </div>
      {current && error && <p role="alert" className="command-error">{error}</p>}
      {report && <div role="status" className="air-result">
        <div className="row split">
          <strong>Lift · {report.lift_arcsec.toFixed(1)}″</strong>
          <span className="muted">{new Date(report.at_ms).toLocaleTimeString()}</span>
        </div>
        <dl className="frame-facts">
          <div><dt>Geometric</dt><dd>{report.geometric_degrees.toFixed(4)}°</dd></div>
          <div><dt>Observed</dt><dd>{report.observed_degrees.toFixed(4)}°</dd></div>
          {report.azimuth_degrees !== null && <div><dt>Azimuth</dt><dd>{report.azimuth_degrees.toFixed(2)}°</dd></div>}
          {source && <div><dt>Earth rotation</dt><dd>{basis}</dd></div>}
        </dl>
        {report.low && <p className="attention">Low altitude · Less reliable</p>}
        <p className="muted">Mount and limits unchanged.</p>
      </div>}
    </form>
  </details>;
}
