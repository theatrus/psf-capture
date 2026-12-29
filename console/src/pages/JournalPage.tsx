import { TriangleAlert } from 'lucide-react';
import { lazy, Suspense, useMemo, useState } from 'react';
import { Link } from 'react-router-dom';
import { describe } from '../format';
import { useRig } from '../hooks/useRig';

const AssistantReport = lazy(async () => ({ default: (await import('../components/GuideAssistant')).AssistantReport }));

const FILTERS = ['All', 'Files', 'Alerts'] as const;

export default function JournalPage() {
  const { journal } = useRig();
  const [query, setQuery] = useState('');
  const [opened, setOpened] = useState<number | null>(null);
  const [filter, setFilter] = useState<(typeof FILTERS)[number]>('All');
  const events = useMemo(() => journal.map(({ seq, at_ms, device, record }) => {
    const { text, attention } = describe(record);
    const at = new Date(at_ms);
    const time = at.toLocaleTimeString();
    const source = device ?? 'Rig';
    return {
      seq, at, time, source, text, attention,
      file: 'file' in record,
      capture: record.kind === 'frame_saved' ? record.issued : undefined,
      guide: record.kind === 'guiding_finished' && record.guiding.assistant ? record.guiding : undefined,
      search: `#${seq} ${time} ${source} ${text}`.toLowerCase(),
    };
  }), [journal]);
  if (!events.length) return <p className="empty">No events</p>;
  const terms = query.trim().toLowerCase().split(/\s+/);
  const shown = events.filter((event) =>
    (filter === 'All' || (filter === 'Files' ? event.file : event.attention)) &&
    terms.every((term) => event.search.includes(term)),
  );
  return (
    <>
      <div className="journal-tools">
        <input
          type="search"
          aria-label="Search events"
          placeholder="Search events"
          value={query}
          onChange={(event) => setQuery(event.target.value)}
        />
        <div role="group" aria-label="Event type">
          {FILTERS.map((name) => (
            <button type="button" key={name} aria-pressed={filter === name} onClick={() => setFilter(name)}>
              {name}
            </button>
          ))}
        </div>
        <span className="muted">{shown.length} of {events.length}</span>
      </div>
      {!shown.length ? (
        <p className="empty">No matches</p>
      ) : (
        <ol className="journal" aria-label="Recent events">
          {shown.map(({ seq, at, time, source, text, attention, capture, guide }) => (
            <li key={seq}>
              <time dateTime={at.toISOString()} title={at.toLocaleString()}>{time}</time>
              <span className="muted">#{seq}</span>
              <b>{source}</b>
              {guide?.assistant ? (
                <div className="journal-test">
                  <button type="button" aria-expanded={opened === seq} className={attention ? 'attention' : undefined}
                    onClick={() => setOpened(opened === seq ? null : seq)}>{text}</button>
                  {opened === seq && (
                    <Suspense fallback={<p className="muted">Loading…</p>}>
                      <p>{guide.request.settings.camera} · {guide.request.settings.seconds} s</p>
                      <AssistantReport test={guide.assistant} active={false} scale={guide.request.settings.scale_arcsec} />
                    </Suspense>
                  )}
                </div>
              ) : (
                <span className={attention ? 'attention' : undefined}>
                  {attention && <TriangleAlert size={16} aria-label="Alert" />}
                  {capture ? <Link to={`/run?capture=${capture}`}>{text}</Link> : text}
                </span>
              )}
            </li>
          ))}
        </ol>
      )}
    </>
  );
}
