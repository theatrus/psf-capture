import type {
  RoofState,
  SafetyKind,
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
  ['roof', 'Roof or dome'],
];

export const RESPONSES: [SafetyResponse, string][] = [
  ['hold', 'End the frame, then wait'],
  ['stop', 'Stop at once'],
  ['park', 'Stop and park'],
  ['close', 'Stop, park and close the roof'],
];

/** What a source of this kind may ask for. A roof that is not open has
 * nothing left to close. */
export const responsesOf = (kind: SafetyKind) =>
  RESPONSES.filter(([response]) => kind === 'monitor' || response !== 'close');

const STEPS: Record<SafetyStep, string> = {
  stopping: 'The equipment is being stopped',
  parking: 'The mount is being parked',
  closing: 'The roof is being closed',
  waiting: 'It is tried again soon',
};

const PHASES: Record<SafetyPhase, string> = {
  unknown: 'Not known yet',
  confirming: 'Not confirmed yet',
  safe: 'Safe',
  grace: 'Safe, but not answering',
  doubtful: 'Safe, but in doubt',
  unsafe: 'Not safe',
  stale: 'Too old',
  faulted: 'Does not work',
};

const ROOFS: Record<RoofState, string> = {
  open: 'open',
  closed: 'closed',
  opening: 'opening',
  closing: 'closing',
  error: 'in trouble',
};

const time = (ms: number) => new Date(ms).toLocaleTimeString();

/** How one source stands, and whether it needs a look. */
export function sourceText(source: SafetySourceState): { text: string; attention: boolean } {
  if (!source.enabled) return { text: 'Off', attention: false };
  if (source.drill) return { text: 'Not safe, for a drill', attention: true };
  return { text: PHASES[source.phase], attention: source.phase !== 'safe' };
}

/** What a source said when it was tried out. */
export const readingText = ({ safe, roof }: SafetyReading) =>
  roof === null ? `It says it is ${safe ? 'safe' : 'not safe'}` : `The roof is ${ROOFS[roof]}`;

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
    parts.push(`${knownUnsafe(state) ? 'Not safe' : 'Not known to be safe yet'}. ${verdict.reason}`);
  }
  if (verdict.is === 'settling') parts.push(`Safe again. Plans go on at ${time(verdict.until_ms)}`);
  const doing = doingText(state);
  if (doing) parts.push(doing);
  for (const { name, overridden_until_ms: until } of sources) {
    if (until !== null) parts.push(`${name} is overridden until ${time(until)}`);
  }
  return parts.length ? `${parts.join('. ')}.` : null;
}

/** What is usual, as the daemon has it. */
export const usualTiming = (kind: SafetyKind): SafetyTiming => ({
  poll_seconds: kind === 'roof' ? 5 : 30,
  timeout_seconds: 1,
  attempts: 3,
  failed_checks: 3,
  unsafe_readings: 1,
  safe_readings: 3,
  max_age_seconds: kind === 'roof' ? 30 : 90,
  hold_seconds: 10,
});

export const TIMINGS: [keyof SafetyTiming, string][] = [
  ['poll_seconds', 'Asked every, s'],
  ['timeout_seconds', 'Time to answer, s'],
  ['attempts', 'Tries for each check'],
  ['failed_checks', 'Failed checks to be unsafe'],
  ['unsafe_readings', 'Unsafe answers to be unsafe'],
  ['safe_readings', 'Safe answers to be safe'],
  ['hold_seconds', 'Safe for at least, s'],
  ['max_age_seconds', 'A safe answer holds for, s'],
];

/** One source as a form's fields hold it. */
export interface SourceDraft {
  /** Tells it from the others while its name changes. */
  key: number;
  name: string;
  kind: SafetyKind;
  address: string;
  device: string;
  enabled: boolean;
  connect: boolean;
  response: SafetyResponse;
  clears: boolean;
  closes: boolean;
  simulated: boolean;
  /** Null for the usual. */
  timing: Record<keyof SafetyTiming, string> | null;
}

const textOf = (timing: SafetyTiming) =>
  Object.fromEntries(TIMINGS.map(([key]) => [key, String(timing[key])])) as Record<keyof SafetyTiming, string>;

export const sourceDraft = (source: SafetySource, key: number): SourceDraft => ({
  ...source,
  key,
  device: String(source.device),
  timing: source.timing && textOf(source.timing),
});

export const newSource = (kind: SafetyKind, key: number): SourceDraft => ({
  key,
  name: kind === 'roof' ? 'Roof' : 'Weather',
  kind,
  address: '',
  device: '0',
  enabled: true,
  connect: false,
  response: kind === 'roof' ? 'stop' : 'park',
  clears: false,
  closes: false,
  simulated: false,
  timing: null,
});

export const ownTiming = (kind: SafetyKind) => textOf(usualTiming(kind));

const numberOf = (text: string) => (text.trim() ? Number(text) : NaN);

/** The source its fields make. Null until they are complete. */
export function sourceOf(draft: SourceDraft): SafetySource | null {
  const { name, kind, address, enabled, connect, response } = draft;
  const device = numberOf(draft.device);
  const given = draft.timing;
  const timing =
    given && (Object.fromEntries(TIMINGS.map(([key]) => [key, numberOf(given[key])])) as unknown as SafetyTiming);
  if (!name.trim() || !address.trim() || !Number.isInteger(device) || device < 0) return null;
  if (timing && !Object.values(timing).every((n) => Number.isFinite(n) && n >= 0)) return null;
  return {
    name: name.trim(),
    kind,
    address: address.trim(),
    device,
    enabled,
    connect,
    response,
    clears: kind === 'roof' && draft.clears,
    closes: kind === 'roof' && draft.closes,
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
