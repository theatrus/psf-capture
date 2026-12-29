import { Layers, Palette, Star } from 'lucide-react';
import { useEffect, useState, type ReactNode } from 'react';
import { captureUrl, frameUrl } from '../api/client';
import type { DeviceId, FrameAnalysis, FrameSummary } from '../api/types';
import { useImageZoom } from '../hooks/useImageZoom';
import NativeTiles from './NativeTiles';
import FieldMap from './FieldMap';
import StackView from './StackView';

interface FrameViewerProps {
  camera: DeviceId;
  capture?: number;
  caption?: ReactNode;
  name: string;
  /** The daemon's run, which with the sequence names the frame. */
  run: string;
  frame: FrameSummary;
  /** The newest analysis, which may be of an earlier frame. */
  analysis: FrameAnalysis | null;
  showStars: boolean;
  onShowStars: (show: boolean) => void;
}

/** A frame whose picture has arrived. */
interface Picture {
  src: string;
  frame: FrameSummary;
}

/** The smallest circle drawn around a star, in screen pixels. */
const MIN_RADIUS = 9;

/**
 * A camera's newest frame, to zoom and pan. Built as PSF Guard's
 * calibration frame viewer is: the last picture stays up until the next
 * has arrived, and the zoom stays where the person left it, so a run of
 * exposures can be watched at one star.
 */
export default function FrameViewer(props: FrameViewerProps) {
  const { frame, camera, caption } = props;
  const id = props.capture ?? frame.capture_id;
  const group = frame.run_frame ? camera + '/local/' + frame.run_frame[0] :
    frame.plan_series ? camera + '/plan/' + frame.plan_series[0] : '';
  const [stacking, choose] = useState('');
  // Surface a failed save, a test shot or a focus exposure immediately.
  // Resume stacking only when the same run produces its next saved light.
  if (group && id && frame.image_type === 'light' && !frame.retry_save) {
    if (stacking === group) {
      const key = JSON.stringify([camera, group, frame.backend, frame.plan_series, frame.filter, frame.object, frame.exposure_seconds,
        frame.width, frame.height, frame.bayer, frame.settings]);
      return <StackView key={key} id={id} camera={camera} caption={caption} single={() => choose('')} />;
    }
    return <SingleFrame {...props} stack={() => choose(group)} />;
  }
  return <SingleFrame {...props} />;
}

function SingleFrame({ camera, capture, caption, name, run, frame, analysis, showStars, onShowStars, stack }:
  FrameViewerProps & { stack?: () => void }) {
  const [color, setColor] = useState(true);
  const base = capture ? captureUrl(capture) : frameUrl(camera, run, frame.sequence);
  const src = frame.bayer && color ? base + '?color=true' : base;
  const [viewport, setViewport] = useState({ width: 0, height: 0 });
  const [shown, setShown] = useState<Picture | null>(null);
  // The analysis of the frame on screen, kept while a newer frame's
  // analysis comes before its picture.
  const [kept, setKept] = useState<FrameAnalysis | null>(null);
  if (analysis && analysis !== kept && analysis.sequence === shown?.frame.sequence) setKept(analysis);
  const [failed, setFailed] = useState<string | null>(null);
  const [attempt, retry] = useState(0);
  // The bitmap's size: the frame's own, or smaller when the daemon binned it.
  const [bitmap, setBitmap] = useState<{ src: string; width: number; height: number } | null>(null);
  const [mode, setMode] = useState<'fit' | 'user'>('fit');
  const [options] = useState(() => ({
    minScale: 0.05,
    maxScale: 20,
    onViewModeChange: setMode,
  }));
  const zoom = useImageZoom(options);
  const { containerRef, zoomToFit } = zoom;

  // A turned phone or a resized window keeps a fitted frame fitted.
  useEffect(() => {
    const container = containerRef.current;
    if (!container) return;
    const resize = () => {
      const { width, height } = container.getBoundingClientRect();
      setViewport({ width, height });
    };
    if (typeof ResizeObserver === 'undefined') return;
    const observer = new ResizeObserver(() => {
      resize();
      if (mode === 'fit') zoomToFit();
    });
    observer.observe(container);
    return () => observer.disconnect();
  }, [containerRef, mode, zoomToFit]);

  const { scale, offsetX, offsetY } = zoom.zoomState;
  const placed = {
    transform: `translate(${offsetX}px, ${offsetY}px) scale(${scale})`,
    transformOrigin: '0 0',
  };
  const drawn = shown && bitmap?.src === shown.src ? bitmap : null;
  // screen pixels to the frame's own
  const framePixels = drawn && shown ? shown.frame.width / drawn.width / scale : 1;

  const stats = kept?.result === 'done' && kept.sequence === shown?.frame.sequence ? kept.stats : null;
  const stars = stats?.stars;
  const zoomToCell = (index: number) => {
    const box = containerRef.current?.getBoundingClientRect();
    if (!box || !drawn || !shown) return;
    // Fill the viewport with the selected third at native resolution or
    // closer. All offsets use the overview dimensions, even for Bayer tiles.
    const next = Math.min(options.maxScale, Math.max(
      shown.frame.width / drawn.width, 3 * box.width / drawn.width, 3 * box.height / drawn.height,
    ));
    const centre = (size: number, span: number, cell: number) => {
      const extent = span * next;
      if (extent <= size) return (size - extent) / 2;
      return Math.max(size - extent, Math.min(0, size / 2 - (cell + 0.5) * extent / 3));
    };
    setMode('user');
    zoom.setZoomState({
      scale: next,
      offsetX: centre(box.width, drawn.width, index % 3),
      offsetY: centre(box.height, drawn.height, Math.floor(index / 3)),
    });
  };

  return (
    <section className="frame-viewer" aria-label="Frame">
      {caption}
      <div
        className={`zoom-container ${zoom.hasOverflow ? 'has-overflow' : ''}`}
        ref={containerRef}
        onWheel={zoom.handleWheel}
        onMouseDown={zoom.handleMouseDown}
        onMouseMove={zoom.handleMouseMove}
        onMouseUp={zoom.handleMouseUp}
        onMouseLeave={zoom.handleMouseUp}
        onTouchStart={zoom.handleTouchStart}
        onTouchMove={zoom.handleTouchMove}
        onTouchEnd={zoom.handleTouchEnd}
        onKeyDown={zoom.handleKeyDown}
        tabIndex={0}
        aria-label={`${name}, frame ${shown?.frame.sequence ?? frame.sequence}`}
      >
        {/* Fetches the next picture. The one on screen changes once it has
            arrived. */}
        <img
          key={src + '-' + attempt}
          className="frame-probe"
          src={src}
          alt=""
          aria-hidden="true"
          onLoad={() => { setFailed(null); setShown({ src, frame }); }}
          onError={() => setFailed(src)}
        />
        {shown && (
          <img
            key={shown.src + '-view'}
            ref={zoom.imageRef}
            className={scale >= 2 ? 'frame-pixels' : undefined}
            src={shown.src}
            alt={`Frame ${shown.frame.sequence} from ${name}`}
            draggable={false}
            style={placed}
            onLoad={(event) => {
              const { naturalWidth: width, naturalHeight: height } = event.currentTarget;
              if (!width || !height) return;
              const box = containerRef.current?.getBoundingClientRect();
              if (box) setViewport({ width: box.width, height: box.height });
              zoom.setImageDimensions(shown.frame.width, shown.frame.height, true);
              if (width !== shown.frame.width) zoom.setImageDimensions(width, height, false);
              zoom.applyBitmapDimensions(width, height, mode === 'fit' ? 'fit' : 'preserve');
              setBitmap({ src: shown.src, width, height });
            }}
          />
        )}
        {shown && drawn && shown.src === src && viewport.width > 0 && viewport.height > 0 &&
          mode === 'user' && scale >= 1 && framePixels <= 2 && (
            <NativeTiles
              key={shown.src + '-tiles'}
              src={shown.src}
              frame={shown.frame}
              viewport={viewport}
              offsetX={offsetX}
              offsetY={offsetY}
              scaleX={scale * drawn.width / shown.frame.width}
              scaleY={scale * drawn.height / shown.frame.height}
            />
          )}
        {shown && drawn && stars && showStars && (
          <svg
            className="frame-stars"
            preserveAspectRatio="none"
            data-testid="frame-stars"
            width={drawn.width}
            height={drawn.height}
            viewBox={`0 0 ${shown.frame.width} ${shown.frame.height}`}
            style={placed}
            strokeWidth={1.5 * framePixels}
            aria-hidden="true"
          >
            {/* A star's position counts pixel centres; the drawing counts
                pixel edges. */}
            {stars.map((star, index) => (
              <circle
                key={index}
                cx={star.x + 0.5}
                cy={star.y + 0.5}
                r={Math.max(star.hfr * 3, MIN_RADIUS * framePixels)}
              />
            ))}
          </svg>
        )}
        {src !== shown?.src && (
          <p className={failed === src && !shown ? 'frame-error' : 'frame-note'} role="status">
            {failed === src ? (capture ? 'File unavailable' : 'Frame unavailable') : 'Loading'}
          </p>
        )}
      </div>
      {failed === src && !shown ? (
        <button type="button" onClick={() => { setFailed(null); retry(n => n + 1); }}>Retry</button>
      ) : <div className="viewer-controls">
        <button type="button" aria-label="Stars" title="Mark stars" aria-pressed={showStars} onClick={() => onShowStars(!showStars)}>
          <Star size={16} aria-hidden="true" />
          <span>Stars</span>
        </button>
        {drawn && stats?.field?.cells.length === 9 && <FieldMap field={stats.field} zoom={zoomToCell} />}
        {stack && <button type="button" onClick={stack} aria-label="Stack" title="Stack saved lights">
          <Layers size={16} aria-hidden="true" /><span>Stack</span>
        </button>}
        {frame.bayer && (
          <button type="button" aria-label="Color" title={color ? 'Show mono' : 'Show color'} aria-pressed={color} onClick={() => setColor(!color)}>
            <Palette size={16} aria-hidden="true" />
            <span>{color ? 'Color' : 'Mono'}</span>
          </button>
        )}
        <div className="zoom-controls" role="group" aria-label="Zoom">
          <button type="button" onClick={zoom.zoomOut} aria-label="Zoom out">
            −
          </button>
          <button type="button" onClick={zoom.zoomToFit}>
            Fit
          </button>
          <button type="button" onClick={zoom.zoomTo100}>
            100%
          </button>
          <button type="button" onClick={zoom.zoomIn} aria-label="Zoom in">
            +
          </button>
          <span>{zoom.getZoomPercentage()}%</span>
        </div>
      </div>}
    </section>
  );
}
