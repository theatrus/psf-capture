import { useEffect, useState } from 'react';
import type { GuideCalibration } from '../api/types';

function Age({ at }: { at: number }) {
  const [now, setNow] = useState(Date.now);
  useEffect(() => {
    const timer = window.setInterval(() => setNow(Date.now()), 60_000);
    return () => window.clearInterval(timer);
  }, []);
  const minutes = Math.max(0, Math.floor((now - at) / 60_000));
  const age = minutes === 0 ? 'Just now' : minutes < 60 ? `${minutes} min ago` :
    minutes < 1440 ? `${Math.floor(minutes / 60)} h ago` : `${Math.floor(minutes / 1440)} d ago`;
  const date = new Date(at);
  return <time dateTime={date.toISOString()} title={date.toLocaleString()}>{age}</time>;
}

export default function CalibrationReport({ calibration: c, held }: {
  calibration: GuideCalibration; held: boolean;
}) {
  const axes = [
    ['RA', c.ra_steps, c.ra_degrees, c.ra_rate],
    ['Dec', c.dec_steps, c.dec_degrees, c.dec_rate],
  ] as const;
  return (
    <section className="calibration-report" aria-label="Calibration">
      <div className="star-title">
        <strong>Calibration</strong>
        <span><Age at={c.made_at_ms} />{c.pier_side && ` · Pier ${c.pier_side}`}</span>
      </div>
      {c.problem && !held && <p className="attention">{c.problem}</p>}
      <table>
        <thead><tr><th>Axis</th><th>Steps</th><th>Angle</th><th>px/s</th></tr></thead>
        <tbody>{axes.map(([axis, steps, angle, rate]) => (
          <tr key={axis}>
            <th scope="row">{axis}</th>
            <td>{steps ?? '—'}</td>
            <td>{rate == null ? '—' : `${angle.toFixed(1)}°`}</td>
            <td>{rate?.toFixed(2) ?? '—'}</td>
          </tr>
        ))}</tbody>
      </table>
      {(c.axis_error != null || c.declination != null) && <p className="muted">
        {[c.axis_error != null && `Axis error ${c.axis_error.toFixed(1)}°`,
          c.declination != null && `Dec ${c.declination.toFixed(1)}°`].filter(Boolean).join(' · ')}
      </p>}
    </section>
  );
}
