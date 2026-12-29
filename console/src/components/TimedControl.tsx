import { useEffect, useState, type ReactNode } from 'react';
import { duration } from '../format';
import { useSend } from '../hooks/useSend';

export function Remaining({ hold }: { hold: { since_ms: number; until_ms: number } }) {
  const [now, setNow] = useState(Date.now);
  useEffect(() => {
    const tick = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(tick);
  }, []);
  const left = Math.ceil((hold.until_ms - Math.max(hold.since_ms, now)) / 1000);
  return <span title={new Date(hold.until_ms).toLocaleTimeString()}>{left > 0 ? duration(left) + ' left' : 'Checking…'}</span>;
}

export function TimedControl({ children, action, disabled, onSend }: {
  children?: ReactNode;
  action: string;
  disabled: boolean;
  onSend: (timing: { seconds: number; reason?: string }) => Promise<unknown>;
}) {
  const { send, sending, error } = useSend();
  const [minutes, setMinutes] = useState('15');
  const [reason, setReason] = useState('');
  const seconds = Math.round(Number(minutes) * 60);
  const valid = Number.isInteger(Number(minutes) * 10) && seconds >= 6 && seconds <= 43200;
  return (
    <form className="controls timed-control" onSubmit={e => {
      e.preventDefault();
      if (valid && !disabled && !sending) void send(async () => {
        await onSend({ seconds, ...(reason.trim() && { reason: reason.trim() }) });
        setReason('');
      });
    }}>
      <div className="equal-fields">
        {children}
        <label>Minutes
          <input type="number" min="0.1" max="720" step="0.1" inputMode="decimal" value={minutes}
            onChange={e => setMinutes(e.target.value)} />
        </label>
      </div>
      <label>Reason
        <input maxLength={120} placeholder="Optional" value={reason} onChange={e => setReason(e.target.value)} />
      </label>
      <button type="submit" disabled={disabled || sending || !valid}>{action}</button>
      {error && <p role="alert" className="command-error">{error}</p>}
    </form>
  );
}
