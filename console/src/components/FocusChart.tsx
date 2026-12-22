import { useEffect, useRef, useState } from 'react';
import type { AutofocusRun, FocusPoint } from '../api/types';

const HEIGHT = 300;
const MARGIN = { top: 26, right: 16, bottom: 40, left: 44 };
const TOOLTIP = 150;

type Measured = FocusPoint & { hfr: NonNullable<FocusPoint['hfr']> };
const isMeasured = (point: FocusPoint): point is Measured => point.hfr !== null;

/** Round values that cover `low` to `high` in about `count` steps. */
function ticks(low: number, high: number, count: number): number[] {
  const rough = (high - low) / count;
  const power = 10 ** Math.floor(Math.log10(rough));
  const step = [1, 2, 2.5, 5, 10].map((n) => n * power).find((n) => n >= rough)!;
  const first = Math.ceil(low / step);
  return Array.from({ length: Math.floor(high / step) - first + 1 }, (_, i) => (first + i) * step);
}

const LEFT_OUT = { outlier: 'Left out: does not fit the others', far: 'Left out: too far from best focus' };

/** Star size against focuser position, with the curve through it. */
export default function FocusChart({ run }: { run: AutofocusRun }) {
  const box = useRef<HTMLDivElement>(null);
  const [width, setWidth] = useState(640);
  const [near, setNear] = useState<number | null>(null);
  useEffect(() => {
    if (!box.current || typeof ResizeObserver === 'undefined') return;
    const observer = new ResizeObserver(([entry]) => setWidth(Math.max(240, entry.contentRect.width)));
    observer.observe(box.current);
    return () => observer.disconnect();
  }, []);

  const { curve, start_position, request } = run;
  const points = run.points.filter(isMeasured).sort((a, b) => a.position - b.position);
  // Room for the points it will take at least, so the axis holds still.
  const reach = request.side * request.step;
  const xs = [...run.points.map((p) => p.position), start_position - reach, start_position + reach];
  const [left, right] = [Math.min(...xs) - request.step / 2, Math.max(...xs) + request.step / 2];
  const top = Math.max(2, ...points.map((p) => p.hfr.median + p.hfr.spread), ...(curve?.line ?? []).map(([, y]) => y));
  const high = top * 1.08;
  const plot = { width: width - MARGIN.left - MARGIN.right, height: HEIGHT - MARGIN.top - MARGIN.bottom };
  const x = (position: number) => MARGIN.left + ((position - left) / (right - left)) * plot.width;
  const y = (hfr: number) => MARGIN.top + plot.height * (1 - hfr / high);
  const floor = MARGIN.top + plot.height;

  const shown = near === null ? undefined : points[near];
  const pointAt = (clientX: number) => {
    const at = clientX - box.current!.getBoundingClientRect().left;
    const away = points.map((p) => Math.abs(x(p.position) - at));
    setNear(points.length ? away.indexOf(Math.min(...away)) : null);
  };
  const step = (by: number) =>
    points.length && setNear((i) => (i === null ? 0 : Math.min(points.length - 1, Math.max(0, i + by))));
  const best = curve && x(curve.position);
  const summary = `Star size at ${points.length} focuser positions${
    curve ? `, best focus at ${Math.round(curve.position)}` : ''
  }. The table below has the values.`;

  return (
    <div className="focus-chart" ref={box}>
      <svg
        width={width}
        height={HEIGHT}
        role="img"
        aria-label={summary}
        tabIndex={0}
        onPointerMove={(event) => pointAt(event.clientX)}
        onPointerDown={(event) => pointAt(event.clientX)}
        onPointerLeave={() => setNear(null)}
        onBlur={() => setNear(null)}
        onKeyDown={(event) => {
          const by = { ArrowLeft: -1, ArrowRight: 1 }[event.key];
          if (by) {
            event.preventDefault();
            step(by);
          }
        }}
      >
        <text className="axis-title" x={MARGIN.left} y={14}>
          Star size (HFR), pixels
        </text>
        <text className="axis-title" x={MARGIN.left + plot.width} y={HEIGHT - 6} textAnchor="end">
          Focuser position
        </text>
        {ticks(0, high, 4).map((value) => (
          <g key={value}>
            <line className="grid" x1={MARGIN.left} x2={MARGIN.left + plot.width} y1={y(value)} y2={y(value)} />
            <text className="tick" x={MARGIN.left - 8} y={y(value)} dy="0.32em" textAnchor="end">
              {Number(value.toFixed(2))}
            </text>
          </g>
        ))}
        {ticks(left, right, Math.max(2, Math.floor(plot.width / 90))).map((value) => (
          <text key={value} className="tick" x={x(value)} y={floor + 18} textAnchor="middle">
            {value.toLocaleString('en')}
          </text>
        ))}
        {curve && best !== null && best >= MARGIN.left && best <= MARGIN.left + plot.width && (
          <g>
            <line className="best" x1={best} x2={best} y1={MARGIN.top} y2={floor} />
            <text
              className="best-label"
              x={best + (best > width / 2 ? -6 : 6)}
              y={MARGIN.top + 10}
              textAnchor={best > width / 2 ? 'end' : 'start'}
            >
              Best focus {Math.round(curve.position).toLocaleString('en')}
            </text>
          </g>
        )}
        {shown && <line className="crosshair" x1={x(shown.position)} x2={x(shown.position)} y1={MARGIN.top} y2={floor} />}
        {curve && (
          <polyline className="curve" points={curve.line.map(([at, hfr]) => `${x(at)},${y(hfr)}`).join(' ')} />
        )}
        {points.map((point, i) => (
          <g key={i} className={`point${point.left_out ? ' left-out' : ''}`}>
            <line
              x1={x(point.position)}
              x2={x(point.position)}
              y1={y(point.hfr.median + point.hfr.spread)}
              y2={y(Math.max(0, point.hfr.median - point.hfr.spread))}
            />
            <circle cx={x(point.position)} cy={y(point.hfr.median)} r={i === near ? 6 : 4.5} />
          </g>
        ))}
      </svg>
      {shown && (
        <div
          className="chart-tooltip"
          style={{
            // on the side of the middle, where the curve leaves room
            left: x(shown.position) + (x(shown.position) > width / 2 ? -TOOLTIP - 12 : 12),
            top: MARGIN.top + 24,
            width: TOOLTIP,
          }}
        >
          <b>{shown.hfr.median.toFixed(2)} px</b> ± {shown.hfr.spread.toFixed(2)}
          <br />
          At {shown.position.toLocaleString('en')}, {shown.hfr.stars} stars
          {shown.left_out && (
            <>
              <br />
              {LEFT_OUT[shown.left_out]}
            </>
          )}
        </div>
      )}
      {points.some((p) => p.left_out) && <p className="muted">Hollow points were left out of the curve.</p>}
    </div>
  );
}

/** Every point as numbers, in the order they were measured. */
export function FocusTable({ run }: { run: AutofocusRun }) {
  return (
    <details className="focus-table">
      <summary>Points measured: {run.points.length}</summary>
      <table>
        <thead>
          <tr>
            <th scope="col">Position</th>
            <th scope="col">HFR, px</th>
            <th scope="col">Spread</th>
            <th scope="col">Stars</th>
            <th scope="col">Note</th>
          </tr>
        </thead>
        <tbody>
          {run.points.map(({ position, hfr, problem, left_out }, i) => (
            <tr key={i}>
              <td>{position}</td>
              <td>{hfr ? hfr.median.toFixed(2) : '–'}</td>
              <td>{hfr ? hfr.spread.toFixed(2) : '–'}</td>
              <td>{hfr ? hfr.stars : '–'}</td>
              <td>{problem ?? (left_out && LEFT_OUT[left_out])}</td>
            </tr>
          ))}
        </tbody>
      </table>
    </details>
  );
}
