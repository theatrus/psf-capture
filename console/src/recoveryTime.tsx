export function when(ms?: number | null) {
  if (!ms || !Number.isFinite(new Date(ms).getTime())) return 'Unknown time';
  const date = new Date(ms);
  return <time dateTime={date.toISOString()} title={date.toLocaleString()}>{date.toLocaleString(undefined,
    { day: 'numeric', month: 'short', hour: '2-digit', minute: '2-digit', second: '2-digit', hourCycle: 'h23' })}</time>;
}
