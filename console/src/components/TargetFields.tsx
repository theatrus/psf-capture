import { useState } from 'react';
import type { Target } from '../api/types';
import { dms, hms, parseDeclination, parseRightAscension } from '../format';
import { useTargets } from '../hooks/useTargets';
import { coverage, pointedAt, renamed, targetNote, utc, type TargetDraft } from '../target';

/** The fields of a target: where it is, and how to look for it. */
export default function TargetFields({
  draft,
  filters,
  onChange,
}: {
  draft: TargetDraft;
  filters: readonly string[];
  onChange: (to: TargetDraft) => void;
}) {
  // not called wrong while it is still being typed
  const [left, setLeft] = useState(false);
  // what was typed as a name, until a target is picked for it
  const [asked, setAsked] = useState('');
  const answer = useTargets(asked);
  const motion = draft.moving?.motion;
  const pick = (target: Target) => {
    setAsked('');
    onChange(pointedAt(draft, target));
  };
  const change = (to: Partial<TargetDraft>) => onChange({ ...draft, ...to });
  const [ra, dec] = [parseRightAscension(draft.ra), parseDeclination(draft.dec)];
  const wrong = [draft.ra.trim() && ra === null && 'right ascension', draft.dec.trim() && dec === null && 'declination'];
  const names = [...new Set([...filters, ...(draft.filter ? [draft.filter] : [])])];
  return (
    <div className="target-fields" onBlur={() => setLeft(true)}>
      <div className="row coordinates">
        <label>
          Target
          <input
            type="text"
            placeholder="M 42"
            autoComplete="off"
            value={draft.name}
            onChange={(e) => {
              setAsked(e.target.value.trim());
              onChange(renamed(draft, e.target.value));
            }}
            onKeyDown={(e) => {
              if (e.key !== 'Enter') return;
              // it picks a target, and must not start a slew
              e.preventDefault();
              if (answer?.targets[0]) pick(answer.targets[0]);
            }}
          />
        </label>
        <label>
          RA (J2000)
          <input
            type="text"
            placeholder="5 35 17"
            autoComplete="off"
            readOnly={!!motion}
            value={draft.ra}
            onChange={(e) => change({ ra: e.target.value, found: false })}
          />
        </label>
        <label>
          Dec (J2000)
          <input
            type="text"
            placeholder="-5 23 28"
            autoComplete="off"
            readOnly={!!motion}
            value={draft.dec}
            onChange={(e) => change({ dec: e.target.value, found: false })}
          />
        </label>
      </div>
      {answer &&
        (answer.targets.length > 0 ? (
          <ul className="targets" aria-label="Matches">
            {answer.targets.map((target) => (
              <li key={`${target.name} ${target.ra_hours}`}>
                <button type="button" onClick={() => pick(target)}>
                  {target.name} <span className="muted">{targetNote(target)}</span>
                </button>
              </li>
            ))}
          </ul>
        ) : (
          <p className="muted">
            {motion ? 'Refresh the local table.' : (answer.error ?? 'No match. Enter coordinates.')}
          </p>
        ))}
      {motion ? (
        <div className="motion-sample">
          <div role="status">
            <strong>{motion.source}</strong>
            <span>Sample {utc(motion.sampled_at_ms, true)} UTC</span>
            <span className="muted">Valid {coverage(motion)}</span>
          </div>
          <button type="button" onClick={() => setAsked(asked ? '' : draft.name)}>{asked ? 'Close' : 'Refresh'}</button>
        </div>
      ) : (
        <p className="muted" role="status">
          {ra !== null && dec !== null
            ? `${hms(ra, 1)}, ${dms(dec)}`
            : left && wrong.some(Boolean)
              ? `Invalid ${wrong.filter(Boolean).join(' and ')}. Use RA hours and Dec degrees.`
              : 'RA in hours · Dec in degrees'}
        </p>
      )}
      <div className="row equal-fields">
        <label>
          Exposure (s)
          <input
            type="number"
            inputMode="decimal"
            step="any"
            value={draft.seconds}
            onChange={(e) => change({ seconds: e.target.value })}
          />
        </label>
        {names.length > 0 && (
          <label>
            Solve filter
            <select value={draft.filter} onChange={(e) => change({ filter: e.target.value })}>
              <option value="">Current</option>
              {names.map((name) => (
                <option key={name} value={name}>
                  {name}
                </option>
              ))}
            </select>
          </label>
        )}
        <label>
          Tolerance (′)
          <input
            type="number"
            inputMode="decimal"
            step="any"
            value={draft.tolerance}
            onChange={(e) => change({ tolerance: e.target.value })}
          />
        </label>
        <label>
          Sky angle (°)
          <input type="number" inputMode="decimal" min={0} max={359.99999} step="any" placeholder="Any"
            value={draft.positionAngle} onChange={(e) => change({ positionAngle: e.target.value })} />
        </label>
        {draft.positionAngle && (
          <label>
            Angle tolerance (°)
            <input type="number" min={0.01} max={10} step="any" inputMode="decimal"
              value={draft.angleTolerance} onChange={(e) => change({ angleTolerance: e.target.value })} />
          </label>
        )}
      </div>
    </div>
  );
}
