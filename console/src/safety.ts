import type {
  RoofState,
  SafetyKind,
  SafetyMetric,
  SafetyPhase,
  SafetyReading,
  SafetyResponse,
  SafetySettings,
  SafetySource,
  SafetySourceState,
  SafetyState,
  SafetyStep,
  SafetyTiming,
} from './api/types';

export const KINDS: [SafetyKind, string][] = [
  ['monitor', 'Safety monitor'],
  ['limit', 'Limit'],
  ['roof', 'Roof / dome'],
];

interface Metric {
  name: string;
  unit: string;
  min?: number;
  max?: number;
  lower?: boolean;
  local?: boolean;
}

export const METRICS: Record<SafetyMetric, Metric> = {
  wind_speed: { name: 'Wind speed', unit: 'm/s', min: 0 },
  wind_gust: { name: 'Wind gust', unit: 'm/s', min: 0 },
  humidity: { name: 'Humidity', unit: '%', min: 0, max: 100 },
  cloud_cover: { name: 'Cloud cover', unit: '%', min: 0, max: 100 },
  rain_rate: { name: 'Rain rate', unit: 'mm/h', min: 0 },
  low_temperature: { name: 'Low temperature', unit: '°C', min: -273.15, max: 500, lower: true },
  high_temperature: { name: 'High temperature', unit: '°C', min: -273.15, max: 500 },
  sun_altitude: { name: 'Sun altitude', unit: '°', min: -90, max: 90, local: true },
  disk_free: { name: 'Free space', unit: 'GB', min: 0, lower: true, local: true },
};

export const RESPONSES: [SafetyResponse, string][] = [
  ['hold', 'Finish frame, then wait'],
  ['stop', 'Stop immediately'],
  ['park', 'Stop & park'],
  ['close', 'Stop, park & close roof'],
];

/** What a source of this kind may ask for. A roof that is not open has
 * nothing left to close. */
export const responsesOf = (kind: SafetyKind) =>
  RESPONSES.filter(([response]) => kind !== 'roof' || response !== 'close');

const STEPS: Record<SafetyStep, string> = {
  warming: 'Warming cameras',
  stopping: 'Stopping equipment',
  parking: 'Parking mount',
  opening: 'Opening roof',
  closing: 'Closing roof',
  waiting: 'Retrying soon',
};

const PHASES: Record<SafetyPhase, string> = {
  unknown: 'Unknown',
  confirming: 'Confirming',
  safe: 'Safe',
  grace: 'No response · grace period',
  doubtful: 'Safety in doubt',
  unsafe: 'Unsafe',
  stale: 'Stale reading',
  faulted: 'Fault',
};

const ROOFS: Record<RoofState, string> = {
  open: 'open',
  closed: 'closed',
  opening: 'opening',
  closing: 'closing',
  error: 'fault',
};

const time = (ms: number) => new Date(ms).toLocaleTimeString();

/** How one source stands, and whether it needs a look. */
export function sourceText(source: SafetySourceState): { text: string; attention: boolean } {
  if (!source.enabled) return { text: 'Off', attention: false };
  if (source.drill) return { text: 'Unsafe · Drill', attention: true };
  return { text: PHASES[source.phase], attention: source.phase !== 'safe' };
}

/** What a source said when it was tried out. */
export function readingText({ safe, roof, sample }: SafetyReading) {
  const verdict = safe ? 'Safe' : 'Unsafe';
  if (sample) return `${verdict} · ${+sample.value.toFixed(3)} ${METRICS[sample.limit.metric].unit} · ${Math.ceil(sample.age_seconds)} s old`;
  return roof === null ? verdict : `Roof ${ROOFS[roof]}`;
}

/** Whether it is known not to be safe, rather than not known yet. */
export const knownUnsafe = ({ verdict, sources }: SafetyState) =>
  verdict.is === 'unsafe' &&
  (!sources.length ||
    sources.some((s) => s.enabled && (s.drill || ['unsafe', 'stale', 'faulted'].includes(s.phase))));

/** What is being done with the equipment, and what did not work. */
export function doingText({ acting, step, trouble }: SafetyState): string | null {
  const doing = acting ? STEPS[step ?? 'stopping'] : null;
  return [trouble, doing].filter((part) => part !== null).join('. ') || null;
}

/** What every page shows of it. Null if there is nothing to say. */
export function bannerText(state: SafetyState): string | null {
  const { verdict, sources } = state;
  const parts: string[] = [];
  // a roof that is being closed says so itself, below
  if (verdict.is === 'unsafe' && !(state.step && !knownUnsafe(state))) {
    parts.push(`${knownUnsafe(state) ? 'Unsafe' : 'Safety unconfirmed'}. ${verdict.reason}`);
  }
  if (verdict.is === 'settling') parts.push(`Safe again. Plans resume at ${time(verdict.until_ms)}`);
  const doing = doingText(state);
  if (doing) parts.push(doing);
  for (const { name, overridden_until_ms: until } of sources) {
    if (until !== null) parts.push(`${name} override until ${time(until)}`);
  }
  return parts.length ? `${parts.join('. ')}.` : null;
}

/** What is usual, as the daemon has it. */
export const usualTiming = (kind: SafetyKind): SafetyTiming => ({
  poll_seconds: kind === 'monitor' ? 30 : 5,
  timeout_seconds: 1,
  attempts: 3,
  failed_checks: kind === 'limit' ? 1 : 3,
  unsafe_readings: 1,
  safe_readings: 3,
  max_age_seconds: kind === 'monitor' ? 90 : 30,
  hold_seconds: 10,
});

export const TIMINGS: [keyof SafetyTiming, string][] = [
  ['poll_seconds', 'Poll interval (s)'],
  ['timeout_seconds', 'Timeout (s)'],
  ['attempts', 'Attempts/check'],
  ['failed_checks', 'Failure threshold'],
  ['unsafe_readings', 'Unsafe readings'],
  ['safe_readings', 'Safe readings'],
  ['hold_seconds', 'Minimum safe time (s)'],
  ['max_age_seconds', 'Max age (s)'],
];

/** One source as a form's fields hold it. */
export interface SourceDraft {
  /** Tells it from the others while its name changes. */
  key: number;
  name: string;
  kind: SafetyKind;
  metric: SafetyMetric;
  threshold: string;
  address: string;
  device: string;
  enabled: boolean;
  connect: boolean;
  response: SafetyResponse;
  clears: boolean;
  closes: boolean;
  opens: boolean;
  follows: boolean;
  simulated: boolean;
  /** Null for the usual. */
  timing: Record<keyof SafetyTiming, string> | null;
}

const textOf = (timing: SafetyTiming) =>
  Object.fromEntries(TIMINGS.map(([key]) => [key, String(timing[key])])) as Record<keyof SafetyTiming, string>;

export const sourceDraft = (source: SafetySource, key: number): SourceDraft => ({
  ...source,
  opens: !!source.opens,
  follows: !!source.follows,
  key,
  metric: source.limit?.metric ?? 'wind_speed',
  threshold: String(source.limit?.threshold ?? ''),
  device: String(source.device),
  timing: source.timing && textOf(source.timing),
});

export const newSource = (kind: SafetyKind, key: number): SourceDraft => ({
  key,
  name: kind === 'roof' ? 'Roof' : kind === 'limit' ? 'Wind speed' : 'Weather',
  metric: 'wind_speed',
  threshold: '',
  kind,
  address: '',
  device: '0',
  enabled: true,
  connect: false,
  response: kind === 'roof' ? 'stop' : kind === 'limit' ? 'hold' : 'park',
  clears: false,
  closes: false,
  opens: false,
  follows: false,
  simulated: false,
  timing: null,
});

export const ownTiming = (kind: SafetyKind) => textOf(usualTiming(kind));

const numberOf = (text: string) => (text.trim() ? Number(text) : NaN);

/** The source its fields make. Null until they are complete. */
export function sourceOf(draft: SourceDraft): SafetySource | null {
  const { name, kind, address, enabled, connect, response } = draft;
  const metric = METRICS[draft.metric];
  const local = kind === 'limit' && metric.local;
  const threshold = numberOf(draft.threshold);
  if (kind === 'limit' && (!Number.isFinite(threshold)
      || (metric.min != null && threshold < metric.min)
      || (metric.max != null && threshold > metric.max))) return null;
  const device = local ? 0 : numberOf(draft.device);
  const given = draft.timing;
  const timing =
    given && (Object.fromEntries(TIMINGS.map(([key]) => [key, numberOf(given[key])])) as unknown as SafetyTiming);
  if (!name.trim() || (!local && !address.trim()) || !Number.isInteger(device) || device < 0) return null;
  if (timing && !Object.values(timing).every((n) => Number.isFinite(n) && n >= 0)) return null;
  return {
    name: name.trim(),
    kind,
    ...(kind === 'limit' && { limit: { metric: draft.metric, threshold } }),
    address: local ? '' : address.trim(),
    device,
    enabled,
    connect: !local && connect,
    response,
    clears: kind === 'roof' && draft.clears,
    closes: kind === 'roof' && draft.closes,
    ...(kind === 'roof' && draft.closes && draft.opens && { opens: true }),
    ...(kind === 'roof' && draft.follows && { follows: true }),
    simulated: kind === 'roof' && draft.simulated,
    timing,
  };
}

/** The settings a form's fields make. Null until they are complete. */
export function settingsOf(drafts: readonly SourceDraft[], minutes: string): SafetySettings | null {
  const sources = drafts.map(sourceOf);
  const resume = numberOf(minutes);
  if (!(resume >= 0) || sources.some((s) => s === null)) return null;
  return { sources: sources as SafetySource[], resume_minutes: resume };
}
