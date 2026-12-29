import { useEffect, useState } from 'react';

const SIDE = 768;
type Size = { width: number; height: number };
type Placement = { scaleX: number; scaleY: number; offsetX: number; offsetY: number };
type Props = Placement & { src: string; frame: Size; viewport: Size };

function bounds({ frame, viewport, scaleX, scaleY, offsetX, offsetY }: Props) {
  const axis = (edge: number, visible: number, scale: number, offset: number) => [
    Math.max(0, Math.floor(-offset / scale / SIDE)),
    Math.ceil(Math.min(edge, (visible - offset) / scale) / SIDE),
  ];
  const [left, right] = axis(frame.width, viewport.width, scaleX, offsetX);
  const [top, bottom] = axis(frame.height, viewport.height, scaleY, offsetY);
  return { left, top, right, bottom };
}

type Bounds = ReturnType<typeof bounds>;

function tiles(frame: Size, { left, top, right, bottom }: Bounds) {
  const result = [];
  // Leave very wide fields on the overview until zoomed in further.
  if ((right - left) * (bottom - top) > 24) return [];
  for (let y = top * SIDE; y < bottom * SIDE; y += SIDE) {
    for (let x = left * SIDE; x < right * SIDE; x += SIDE) {
      result.push({ x, y, width: Math.min(SIDE, frame.width - x), height: Math.min(SIDE, frame.height - y) });
    }
  }
  return result;
}

/** Keep the overview underneath. Only fetch new tiles once the visible
 * grid settles, and keep existing pixels anchored as the user pans. */
export default function NativeTiles(props: Props) {
  const { src, frame, offsetX, offsetY, scaleX, scaleY } = props;
  const { left, top, right, bottom } = bounds(props);
  const [grid, setGrid] = useState<Bounds | null>(null);
  const [failed, setFailed] = useState(false);
  useEffect(() => {
    const timer = window.setTimeout(() => {
      setGrid({ left, top, right, bottom });
      setFailed(false);
    }, 90);
    return () => window.clearTimeout(timer);
  }, [left, top, right, bottom]);
  if (!grid) return null;
  const url = src + (src.includes('?') ? '&' : '?');
  return <>
    {tiles(frame, grid).map(({ x, y, width, height }) => (
      <img
        key={`${x},${y}`}
        src={`${url}x=${x}&y=${y}&width=${width}&height=${height}`}
        className={scaleX >= 1.5 ? 'frame-tile frame-pixels' : 'frame-tile'}
        alt=""
        aria-hidden="true"
        draggable={false}
        decoding="async"
        style={{
          transformOrigin: '0 0',
          transform: `translate(${offsetX + x * scaleX}px, ${offsetY + y * scaleY}px) scale(${scaleX}, ${scaleY})`,
        }}
        onError={event => { event.currentTarget.hidden = true; setFailed(true); }}
      />
    ))}
    {failed && <p role="status" className="frame-note">Overview only</p>}
  </>;
}
