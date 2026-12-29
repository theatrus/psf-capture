import { TriangleAlert } from 'lucide-react';
import { lazy, Suspense, useEffect, useMemo, useState } from 'react';
import { Link, useSearchParams } from 'react-router-dom';
import { RoutineReport } from '../components/RoutineProgress';
import { getEvent } from '../api/client';
import type { JournalEntry } from '../api/types';
import { describe, measured, stepNames } from '../format';
import { useRig } from '../hooks/useRig';
import { useAlerts } from '../hooks/useAlerts';
import { AlertPanel } from '../components/Alerts';

const BacklashResults = lazy(async () => ({ default: (await import('../components/Backlash')).BacklashResults }));
const AssistantReport = lazy(async () => ({ default: (await import('../components/GuideAssistant')).AssistantReport }));

const FILTERS = ['All', 'Files', 'Alerts'] as const;

function SingleEvent({ seq }: { seq: number }) {
  const [entry, setEntry] = useState<JournalEntry>();
  const [error, setError] = useState('');
  useEffect(() => {
    let current = true;
    getEvent(seq).then(
      e => { if (current) setEntry(e); },
      e => { if (current) setError(e.message); },
    );
    return () => { current = false; };
  }, [seq]);
  return (
    <section className="panel controls event-detail" aria-label="Selected event">
      <div className="row"><h3>Event #{seq}</h3><Link to="/journal">All events</Link></div>
      {error ? <p role="alert">{error}</p> : !entry ? <p>Loading…</p> : (
        <>
          <p>{new Date(entry.at_ms).toLocaleString()} · {entry.device ?? 'Rig'}</p>
          <p>{describe(entry.record).text}</p>
          {entry.record.kind === 'routine_progress' && <RoutineReport run={entry.record.run} />}
          {entry.record.kind === 'autofocus_finished' && entry.record.run.backlash && (
            <Suspense fallback={<p>Loading…</p>}><BacklashResults run={entry.record.run} /></Suspense>
          )}
          {entry.record.kind === 'command_finished' && (
            <>
              {entry.record.measurements?.readings.map(r => <p key={r.step}>{stepNames[r.step]} · {measured(r)}</p>)}
              <Link to={`/journal?entry=${entry.record.issued}`}>Command #{entry.record.issued}</Link>
            </>
          )}
        </>
      )}
    </section>
  );
}

export default function JournalPage() {
  const [search, setSearch] = useSearchParams();
  const seq = Number(search.get('entry'));
  const { journal, devices } = useRig();
  const cameras = new Set(devices.filter(d => d.class === 'camera').map(d => d.id));
  const { list } = useAlerts();
  const [query, setQuery] = useState('');
  const frameLink = (camera: string, id: number) =>
    `/run${cameras.has(camera) ? '/' + encodeURIComponent(camera) : ''}?capture=${id}`;
  const [opened, setOpened] = useState<number | null>(null);
  const view = search.get('view');
  const filter = view === 'alerts' ? 'Alerts' : view === 'files' ? 'Files' : 'All';
  const setFilter = (name: (typeof FILTERS)[number]) => setSearch(name === 'All' ? {} : { view: name.toLowerCase() }, { replace: true });
  const events = useMemo(() => journal.map(({ seq, at_ms, device, record }) => {
    const { text, attention } = describe(record);
    const at = new Date(at_ms);
    const time = at.toLocaleTimeString();
    const source = device ?? 'Rig';
    return {
      seq, at, time, source, text, attention,
      file: 'file' in record,
      capture: record.kind === 'frame_saved' ? record.issued : undefined,
      details: record.kind === 'routine_progress' || (record.kind === 'autofocus_finished' && record.run.backlash),
      guide: record.kind === 'guiding_finished' && record.guiding.assistant ? record.guiding : undefined,
      search: `#${seq} ${time} ${source} ${text}`.toLowerCase(),
    };
  }), [journal]);
  if (Number.isSafeInteger(seq) && seq > 0) return <SingleEvent seq={seq} key={seq} />;
  if (!events.length && filter !== 'Alerts') return <p className="empty">No events</p>;
  const terms = query.trim().toLowerCase().split(/\s+/);
  const notices = filter === 'Alerts' ? list.filter(n => {
    const text = [n.title, n.subject, n.detail, n.action].join(' ').toLowerCase();
    return terms.every(term => text.includes(term));
  }) : [];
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
        <span className="muted">{filter === 'Alerts' ? (shown.length + notices.length) + ' shown' : shown.length + ' of ' + events.length}</span>
      </div>
      {filter === 'Alerts' && <AlertPanel notices={notices} filtered={!!query.trim()} />}
      {!shown.length ? (
        notices.length ? null : <p className="empty">{filter === 'Alerts' && !terms.some(Boolean) ? 'No alerts' : 'No matches'}</p>
      ) : (
        <ol className="journal" aria-label="Recent events">
          {shown.map(({ seq, at, time, source, text, attention, capture, guide, details }) => (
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
                  {details ? <Link to={`/journal?entry=${seq}`}>{text}</Link> : capture ? <Link to={frameLink(source, capture)}>{text}</Link> : text}
                </span>
              )}
            </li>
          ))}
        </ol>
      )}
    </>
  );
}
