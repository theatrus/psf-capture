import { describe } from '../format';
import { useRig } from '../hooks/useRig';

export default function JournalPage() {
  const { journal } = useRig();
  if (!journal.length) return <p className="empty">The journal is empty.</p>;
  return (
    <ol className="journal">
      {journal.map(({ seq, at_ms, device, record }) => {
        const { text, attention } = describe(record);
        const at = new Date(at_ms);
        return (
          <li key={seq}>
            <time dateTime={at.toISOString()} title={at.toLocaleString()}>
              {at.toLocaleTimeString()}
            </time>
            <span className="muted">#{seq}</span>
            {device && <b>{device}</b>}
            <span className={attention ? 'attention' : undefined}>{text}</span>
          </li>
        );
      })}
    </ol>
  );
}
