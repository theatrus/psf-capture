/** Says that a part of the console crashed, and why. */
export default function Crashed({ what, error, action, onAction }: {
  what: string;
  error: unknown;
  action: string;
  onAction: () => void;
}) {
  return (
    <div className="crashed" role="alert">
      <p>{what} crashed. The daemon and the rig go on without it.</p>
      <p className="muted">{error instanceof Error ? error.message : String(error)}</p>
      <button type="button" onClick={onAction}>
        {action}
      </button>
    </div>
  );
}
