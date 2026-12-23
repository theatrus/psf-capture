import { useState } from 'react';
import { dms, hms, parseDeclination, parseRightAscension } from '../format';
import type { TargetDraft } from '../target';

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
  const change = (to: Partial<TargetDraft>) => onChange({ ...draft, ...to });
  const [ra, dec] = [parseRightAscension(draft.ra), parseDeclination(draft.dec)];
  const wrong = [draft.ra.trim() && ra === null && 'right ascension', draft.dec.trim() && dec === null && 'declination'];
  const names = [...new Set([...filters, ...(draft.filter ? [draft.filter] : [])])];
  return (
    <div className="target-fields" onBlur={() => setLeft(true)}>
      <div className="row">
        <label>
          Name
          <input type="text" placeholder="Optional" value={draft.name} onChange={(e) => change({ name: e.target.value })} />
        </label>
        <label>
          RA, J2000
          <input
            type="text"
            placeholder="5 35 17"
            autoComplete="off"
            value={draft.ra}
            onChange={(e) => change({ ra: e.target.value })}
          />
        </label>
        <label>
          Dec, J2000
          <input
            type="text"
            placeholder="-5 23 28"
            autoComplete="off"
            value={draft.dec}
            onChange={(e) => change({ dec: e.target.value })}
          />
        </label>
      </div>
      <p className="muted" role="status">
        {ra !== null && dec !== null
          ? `Reads as ${hms(ra, 1)}, ${dms(dec)}`
          : left && wrong.some(Boolean)
            ? `This is no ${wrong.filter(Boolean).join(' or ')}. Write hours for RA and degrees for Dec, as 5 35 17 or 5.588.`
            : 'Hours for RA and degrees for Dec, as 5 35 17 or 5.588.'}
      </p>
      <div className="row">
        <label>
          Solve seconds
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
              <option value="">As it is</option>
              {names.map((name) => (
                <option key={name} value={name}>
                  {name}
                </option>
              ))}
            </select>
          </label>
        )}
        <label>
          Within, arcminutes
          <input
            type="number"
            inputMode="decimal"
            step="any"
            value={draft.tolerance}
            onChange={(e) => change({ tolerance: e.target.value })}
          />
        </label>
      </div>
    </div>
  );
}
