import { useRig } from '../hooks/useRig';

export default function CloudGuard({ enabled, onChange }: {
  enabled?: boolean;
  onChange: (enabled: boolean) => void;
}) {
  const { safety } = useRig();
  return (
    <>
      <label className="check">
        <input type="checkbox" checked={!!enabled} onChange={e => onChange(e.target.checked)} />
        Cloud hold
      </label>
      {enabled && <p className="muted">
        Park on star loss. Retry every 5 min for up to 1 h.
        {safety?.verdict.is === 'unwatched' && ' Add a safety monitor for automatic retries.'}
      </p>}
    </>
  );
}
