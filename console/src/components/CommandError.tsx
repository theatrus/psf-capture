import type { CommandFailure } from '../hooks/useCommand';

export default function CommandError({ failure }: { failure: CommandFailure | null }) {
  if (!failure) return null;
  return failure.aborted ? (
    <p className="muted" role="status">
      {failure.text}
    </p>
  ) : (
    <p className="command-error" role="alert">
      {failure.text}
    </p>
  );
}
