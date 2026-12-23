import { useState } from 'react';
import type { GuideStep } from '../api/types';
import { ticks } from '../chart';
import { guideDistance } from '../format';
import { useWidth } from '../hooks/useWidth';

const HEIGHT = 260;
const MARGIN = { top: 26, right: 16, bottom: 40, left: 44 };
const TOOLTIP = 210;
/** The least time the chart spans, in seconds, so the first steps are not
 *  drawn far apart. */
const SPAN = 60;

const pulse = (ms: number, positive: string, negative: string) =>
  ms === 0 ? 'none' : `${Math.abs(ms)} ms ${ms > 0 ? positive : negative}`;
const raPulse = (step: GuideStep) => pulse(step.ra_pulse_ms, 'east', 'west');
const decPulse = (step: GuideStep) => pulse(step.dec_pulse_ms, 'north', 'south');

/** How far the star was from its place over the last steps, on each axis.
 *  There has to be a step. */
export default function GuideChart({ steps, scale }: { steps: readonly GuideStep[]; scale: number | null }) {
  const { box, width } = useWidth();
  const [near, setNear] = useState<number | null>(null);
  const last = steps[steps.length - 1];
  const unit = scale ?? 1;
  const seconds = (step: GuideStep) => (step.at_ms - last.at_ms) / 1000;
  const span = Math.max(SPAN, -seconds(steps[0]));
  // A dither goes far out of the usual range. It leaves the plot, or all
  // the rest would be flat.
  const settled = steps.filter((s) => !s.settling);
  const errors = (settled.length ? settled : steps).map((s) => Math.max(Math.abs(s.ra), Math.abs(s.dec)) * unit);
  const high = Math.max(scale ? 1 : 0.5, ...errors) * 1.1;
  const plot = { width: width - MARGIN.left - MARGIN.right, height: HEIGHT - MARGIN.top - MARGIN.bottom };
  const floor = MARGIN.top + plot.height;
  const x = (step: GuideStep) => MARGIN.left + plot.width * (1 + seconds(step) / span);
  const inside = (value: number) => Math.min(high, Math.max(-high, value));
  const y = (value: number) => MARGIN.top + (plot.height * (1 - value / high)) / 2;
  const line = (axis: 'ra' | 'dec') => steps.map((s) => `${x(s)},${y(s[axis] * unit)}`).join(' ');
  // each stretch of steps that had not settled, as its first and last
  const unsettled: [GuideStep, GuideStep][] = [];
  steps.forEach((step, i) => {
    if (!step.settling) return;
    if (steps[i - 1]?.settling) unsettled[unsettled.length - 1][1] = step;
    else unsettled.push([step, step]);
  });

  const shown = near === null ? undefined : steps[Math.min(near, steps.length - 1)];
  const pointAt = (clientX: number) => {
    const at = clientX - box.current!.getBoundingClientRect().left;
    const away = steps.map((s) => Math.abs(x(s) - at));
    setNear(away.indexOf(Math.min(...away)));
  };
  const move = (by: number) =>
    setNear((i) => Math.min(steps.length - 1, Math.max(0, i === null ? steps.length - 1 : i + by)));
  return (
    <div className="focus-chart" ref={box}>
      <div className="chart-legend" aria-hidden="true">
        <span className="ra">Right ascension</span>
        <span className="dec">Declination</span>
        {unsettled.length > 0 && <span className="unsettled">Settling</span>}
      </div>
      <svg
        width={width}
        height={HEIGHT}
        role="img"
        aria-label={`Guiding errors over the last ${steps.length} steps. The table below has the values.`}
        tabIndex={0}
        onPointerMove={(event) => pointAt(event.clientX)}
        onPointerDown={(event) => pointAt(event.clientX)}
        onPointerLeave={() => setNear(null)}
        onBlur={() => setNear(null)}
        onKeyDown={(event) => {
          const by = { ArrowLeft: -1, ArrowRight: 1 }[event.key];
          if (by) {
            event.preventDefault();
            move(by);
          }
        }}
      >
        {unsettled.map(([from, to]) => (
          <rect
            key={from.frame}
            className="unsettled"
            x={x(from) - 2}
            width={x(to) - x(from) + 4}
            y={MARGIN.top}
            height={plot.height}
          />
        ))}
        <text className="axis-title" x={MARGIN.left} y={14}>
          Error, {scale ? 'arcseconds' : 'pixels'}
        </text>
        <text className="axis-title" x={MARGIN.left + plot.width} y={HEIGHT - 6} textAnchor="end">
          Seconds before the last step
        </text>
        {ticks(-high, high, 4).map((value) => (
          <g key={value} className={Math.abs(value) < 1e-9 ? 'zero' : undefined}>
            <line className="grid" x1={MARGIN.left} x2={MARGIN.left + plot.width} y1={y(value)} y2={y(value)} />
            <text className="tick" x={MARGIN.left - 8} y={y(value)} dy="0.32em" textAnchor="end">
              {String(Number(value.toFixed(2))).replace('-', '−')}
            </text>
          </g>
        ))}
        {ticks(0, span, Math.max(2, Math.floor(plot.width / 90))).map((value) => (
          <text
            key={value}
            className="tick"
            x={MARGIN.left + plot.width * (1 - value / span)}
            y={floor + 18}
            textAnchor="middle"
          >
            {value}
          </text>
        ))}
        {shown && <line className="crosshair" x1={x(shown)} x2={x(shown)} y1={MARGIN.top} y2={floor} />}
        <clipPath id="guide-plot">
          <rect x={MARGIN.left} y={MARGIN.top} width={plot.width} height={plot.height} />
        </clipPath>
        <g clipPath="url(#guide-plot)">
          <polyline className="curve second" points={line('dec')} />
          <polyline className="curve" points={line('ra')} />
        </g>
        {shown && (
          <>
            <circle className="mark second" cx={x(shown)} cy={y(inside(shown.dec * unit))} r={4.5} />
            <circle className="mark" cx={x(shown)} cy={y(inside(shown.ra * unit))} r={4.5} />
          </>
        )}
      </svg>
      {shown && (
        <div
          className="chart-tooltip"
          style={{
            left: x(shown) + (x(shown) > width / 2 ? -TOOLTIP - 12 : 12),
            top: MARGIN.top + 34,
            width: TOOLTIP,
          }}
        >
          RA <b>{guideDistance(shown.ra, scale)}</b>, pulse {raPulse(shown)}
          <br />
          Dec <b>{guideDistance(shown.dec, scale)}</b>, pulse {decPulse(shown)}
          <br />
          {new Date(shown.at_ms).toLocaleTimeString()}
          {shown.settling && ', settling'}
        </div>
      )}
    </div>
  );
}

/** The steps as numbers, the newest first. */
export function GuideTable({ steps, scale }: { steps: readonly GuideStep[]; scale: number | null }) {
  return (
    <details className="focus-table">
      <summary>Last steps: {steps.length}</summary>
      <table>
        <thead>
          <tr>
            <th scope="col">Time</th>
            <th scope="col">RA</th>
            <th scope="col">Dec</th>
            <th scope="col">RA pulse</th>
            <th scope="col">Dec pulse</th>
            <th scope="col">SNR</th>
            <th scope="col">Note</th>
          </tr>
        </thead>
        <tbody>
          {[...steps].reverse().map((step) => (
            <tr key={step.frame}>
              <td>{new Date(step.at_ms).toLocaleTimeString()}</td>
              <td>{guideDistance(step.ra, scale)}</td>
              <td>{guideDistance(step.dec, scale)}</td>
              <td>{raPulse(step)}</td>
              <td>{decPulse(step)}</td>
              <td>{step.snr.toFixed(0)}</td>
              <td>{step.settling && 'Settling'}</td>
            </tr>
          ))}
        </tbody>
      </table>
    </details>
  );
}
