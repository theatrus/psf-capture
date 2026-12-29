import { Grid3X3, Star, X } from 'lucide-react';
import { useEffect, useId, useRef, useState } from 'react';
import type { FieldStats } from '../api/types';

const regions = ['Top left', 'Top', 'Top right', 'Left', 'Centre', 'Right', 'Bottom left', 'Bottom', 'Bottom right'];
const percent = (value: number) => value.toFixed(1) + '%';

export default function FieldMap({ field, zoom }: { field: FieldStats; zoom: (cell: number) => void }) {
  const [open, setOpen] = useState(false);
  const button = useRef<HTMLButtonElement>(null);
  const panel = useRef<HTMLDivElement>(null);
  const id = useId();
  useEffect(() => {
    if (!open) return;
    function dismiss(event: Event) {
      const node = event.target as Node;
      if (!panel.current?.contains(node) && !button.current?.contains(node)) setOpen(false);
    }
    document.addEventListener('pointerdown', dismiss);
    document.addEventListener('focusin', dismiss);
    return () => {
      document.removeEventListener('pointerdown', dismiss);
      document.removeEventListener('focusin', dismiss);
    };
  }, [open]);
  const close = () => {
    setOpen(false);
    button.current?.focus({ preventScroll: true });
  };
  const values = field.cells.flatMap(c => c.hfr !== null && c.stars >= field.minimum_stars ? [c.hfr] : []);
  const low = Math.min(...values);
  const high = Math.max(...values);
  return (
    <>
      <button type="button" ref={button} aria-label="Field" title="Field sharpness" aria-expanded={open}
        aria-controls={open ? id : undefined} onClick={() => setOpen(!open)}
        onKeyDown={e => { if (e.key === 'Escape') close(); }}>
        <Grid3X3 size={16} aria-hidden="true" /><span>Field</span>
      </button>
      {open && (
        <div ref={panel} id={id} role="group" aria-label="Field sharpness" className="field-map"
          onKeyDown={e => { if (e.key === 'Escape') close(); }}>
          <div className="field-heading">
            <strong>HFR · px</strong>
            <span>{field.minimum_stars}+ stars</span>
            <button type="button" aria-label="Close field" onClick={close}><X size={16} /></button>
          </div>
          <div className="field-cells">
            {field.cells.map(({ stars, hfr }, index) => {
              const reliable = hfr !== null && stars >= field.minimum_stars;
              const shade = reliable && high > low ? Math.round(22 * (hfr - low) / (high - low)) : 0;
              const size = hfr === null ? '—' : hfr.toFixed(2);
              const count = stars + (stars === 1 ? ' star' : ' stars');
              const hint = hfr === null ? 'No stars' : `HFR ${size} px · ${count}${reliable ? '' : ' · Sparse'}`;
              return (
                <button type="button" key={index} className={reliable ? undefined : 'sparse'}
                  title={`Zoom · ${regions[index]} · ${hint}`} aria-label={`${regions[index]} · ${hint}`}
                  style={shade ? { backgroundColor: `color-mix(in srgb, var(--color-primary) ${shade}%, var(--color-bg-tertiary))` } : undefined}
                  onClick={() => { zoom(index); close(); }}>
                  <b>{size}</b>
                  <span><Star size={11} aria-hidden="true" />{stars}</span>
                </button>
              );
            })}
          </div>
          <div className="field-summary">
            {field.spread_percent == null ? <span>Sparse corners</span> :
              <span title="Corner spread relative to median HFR">Spread <b>{percent(field.spread_percent)}</b></span>}
            {field.curvature_percent != null &&
              <span title="Mean corner HFR relative to the centre">Corners <b>{percent(field.curvature_percent)}</b></span>}
          </div>
        </div>
      )}
    </>
  );
}
