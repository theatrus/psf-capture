import { ApiError, EVENTS_URL, getJournal, getSession, liveRig, signIn, signOut } from './client';
import type { RecoveryReport, RoutineRun, RoutineState, AutomationHold, CameraLoop, GuideDarks, AutofocusRun, AutofocusTriggers, FilterOffsets, Centering, PolarAlignment, PointingSurvey, DeviceSummary, DirectorState, ExposureRun, SavedSequence, Guiding, JournalEntry, RigEvent, SafetyState, Session, SignIn } from './types';

/** `live`: the stream is open. `reconnecting`: it dropped, and what is
 *  shown may be old. */
export type Link = 'connecting' | 'live' | 'reconnecting';

export interface RigState {
  /** Null until the daemon has said; its role is null while signed out. */
  session: Session | null;
  liveError?: string;
  link: Link;
  /** The daemon's run, from its event IDs. Names frames; see `frameUrl`. */
  run: string;
  /** False until the first snapshot. */
  loaded: boolean;
  devices: readonly DeviceSummary[];
  /** The run under way, or the last one. */
  autofocus: AutofocusRun | null;
  /** When runs start by themselves, for each camera that has any. */
  triggers: readonly AutofocusTriggers[];
  offsets: readonly FilterOffsets[];
  /** The centring under way, or the last one. */
  centering: Centering | null;
  polar: PolarAlignment | null;
  survey: PointingSurvey | null;
  /** Each camera's exposure run: the one under way, or the last one. */
  recovery?: RecoveryReport;
  automationHold: AutomationHold | null;
  routines?: RoutineState;
  cameraLoops: readonly CameraLoop[];
  guideDarks: GuideDarks;
  exposureRuns: readonly ExposureRun[];
  sequences: readonly SavedSequence[];
  siteConfigured: boolean;
  /** The guiding under way, or the last one. */
  guiding: Guiding | null;
  /** What PSF Guard is to the rig, and what it plans. */
  director: DirectorState | null;
  /** What watches the weather and the roof, and what it says. */
  safety: SafetyState | null;
  /** Newest first. */
  journal: readonly JournalEntry[];
}

/** Only new changes on an authenticated stream, after snapshot or replay. */
type Fresh = (before: RigState, event: RigEvent, after: RigState) => void;

export const JOURNAL_KEPT = 300;

// The daemon sends a full snapshot on reconnect. Fold subsequent journal
// updates by invocation ID so a past run can never cancel a newer one.
export function withProgress(state: RoutineState, run: RoutineRun): RoutineState {
  const other = (r: RoutineRun) => r.id !== run.id;
  const next = {
    ...state,
    active: state.active.filter(other),
    interrupted: state.interrupted.filter(other),
    recent: state.recent.filter(other),
  };
  if (run.stage.stage === 'running' || run.stage.stage === 'cancelling') {
    next.active.unshift(run);
  } else if (run.stage.stage === 'interrupted' && !run.acknowledged_by) {
    next.interrupted.unshift(run);
  } else {
    next.recent = [run, ...next.recent].slice(0, 16);
  }
  return next;
}
/** As many as the daemon keeps. */
const STEPS_KEPT = 120;
const RETRY_MS = 3000;
// The daemon emits a heartbeat after five quiet seconds.
const SILENT_MS = 15_000;
/** A phone that slept this long may hold a stream that is dead but still
 *  reads as open. */
const SLEPT_MS = 10_000;

const EMPTY: RigState = {
  session: null,
  link: 'connecting',
  run: '',
  loaded: false,
  devices: [],
  autofocus: null,
  triggers: [],
  offsets: [],
  centering: null,
  polar: null,
  survey: null,
  automationHold: null,
  cameraLoops: [],
  guideDarks: { items: [], job: null, problem: null },
  exposureRuns: [],
  sequences: [],
  siteConfigured: false,
  guiding: null,
  director: null,
  safety: null,
  journal: [],
};

/**
 * The rig as the daemon's event stream tells it: a snapshot, then each
 * change. The browser reconnects by itself after most breaks and names the
 * last event it saw; the store covers the breaks the browser gives up on.
 */
export class RigStore {
  private state = EMPTY;
  private version = 0;
  /** Counts questions about the session, so an answer from before a
   *  sign-in cannot undo it. */
  private asked = 0;
  private source: EventSource | null = null;
  private retry: ReturnType<typeof setTimeout> | undefined;
  private silence: ReturnType<typeof setTimeout> | undefined;
  private hiddenAt: number | null = null;
  private readonly listeners = new Set<() => void>();
  private readonly updates = new Set<Fresh>();

  onFresh = (listener: Fresh) => {
    this.updates.add(listener);
    return () => { this.updates.delete(listener); };
  };

  getState = (): RigState => this.state;

  subscribe = (listener: () => void): (() => void) => {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  };

  start(): () => void {
    this.connect();
    document.addEventListener('visibilitychange', this.onVisibility);
    return () => {
      document.removeEventListener('visibilitychange', this.onVisibility);
      this.close();
    };
  }

  private set(change: Partial<RigState>) {
    this.state = { ...this.state, ...change };
    this.listeners.forEach((listener) => listener());
  }

  private close() {
    clearTimeout(this.retry);
    clearTimeout(this.silence);
    this.source?.removeEventListener('heartbeat', this.heard);
    if (this.source) {
      this.source.onopen = this.source.onerror = this.source.onmessage = null;
      this.source.close();
    }
    this.source = null;
  }

  async signIn(who: SignIn) {
    const session = await signIn(who);
    this.asked++;
    this.set({ session });
    this.open();
  }

  /** Forgets the rig too: the next person here may not be allowed to see it. */
  async signOut() {
    await signOut();
    this.asked++;
    this.close();
    this.version = 0;
    this.set({ ...EMPTY, session: { accounts: true, name: null, role: null } });
  }

  /** Opens the stream and asks who this browser is, at the same time. The
   *  stream alone cannot tell a refusal from a daemon that is away. */
  private connect() {
    this.open();
    this.checkSession();
  }

  private checkSession() {
    const asked = ++this.asked;
    getSession().then(
      (session) => {
        if (asked !== this.asked) return;
        if (session.role === null) {
          this.close();
          this.version = 0;
          this.set({ ...EMPTY, session });
        } else {
          this.set({ session, liveError: undefined });
        }
      },
      (error: unknown) => {
        if (asked !== this.asked || !(error instanceof ApiError)) return;
        if (error.code !== 'signed_out' && error.code !== 'forbidden') return;
        if (!this.state.session?.live && !liveRig()) return;
        this.close();
        this.version = 0;
        this.set({ ...EMPTY, session: { live: true, accounts: true, name: null, role: null }, liveError: error.message });
      },
    );
  }

  private open() {
    this.close();
    const source = new EventSource(EVENTS_URL);
    this.source = source;
    let current = false;
    source.onopen = () => {
      if (this.source !== source) return;
      current = false;
      if (this.state.link === 'reconnecting' && this.state.session?.accounts) this.checkSession();
      this.heard();
      this.set({ link: 'live' });
    };
    source.addEventListener('heartbeat', this.heard);
    source.addEventListener('current', () => { current = true; });
    source.onmessage = (message) => {
      if (this.source !== source) return;
      this.heard();
      const event = JSON.parse(message.data) as RigEvent;
      const before = this.state;
      const fresh = current && before.loaded && before.link === 'live' && before.session?.role && event.version > this.version;
      this.apply(event, message.lastEventId.split('-')[0]);
      if (event.type === 'snapshot') {
        current = true;
      } else if (fresh) {
        this.updates.forEach(listener => listener(before, event, this.state));
      }
    };
    source.onerror = () => {
      if (this.source !== source) return;
      current = false;
      clearTimeout(this.silence);
      this.set({ link: 'reconnecting' });
      // Revocation closes the stream. Confirm immediately instead of
      // leaving a cached image visible through browser retries.
      if (this.state.session?.accounts) this.checkSession();
      // An answer that is not a stream, such as a proxy's 502, ends the
      // browser's own retries.
      if (source.readyState === EventSource.CLOSED) {
        clearTimeout(this.retry);
        this.retry = setTimeout(() => this.connect(), RETRY_MS);
      }
    };
  }

  private heard = () => {
    if (this.hiddenAt !== null) return;
    clearTimeout(this.silence);
    this.silence = setTimeout(() => {
      this.set({ link: 'reconnecting' });
      this.connect();
    }, SILENT_MS);
  };

  private onVisibility = () => {
    if (document.visibilityState === 'hidden') {
      clearTimeout(this.silence);
      this.hiddenAt = Date.now();
      return;
    }
    const slept = this.hiddenAt !== null && Date.now() - this.hiddenAt > SLEPT_MS;
    this.hiddenAt = null;
    if (this.state.session?.role === null) return;
    if (slept) {
      this.set({ link: 'reconnecting' });
      this.connect();
    } else if (this.state.link === 'live') {
      this.heard();
    }
  };

  private apply(event: RigEvent, run: string) {
    if (event.type === 'journal') {
      if (event.version > this.version && event.entry.record.kind === 'filter_offsets_set') {
        this.set({ offsets: event.entry.record.profiles });
      }
      const { routines } = this.state;
      const { record } = event.entry;
      if (event.version > this.version && routines) {
        if (record.kind === 'routines_changed') {
          this.set({ routines: { ...routines, book: record.book, duties: [] } });
        } else if (record.kind === 'routine_progress') {
          this.set({ routines: withProgress(routines, record.run) });
        }
      }
      this.addEntries([event.entry]);
    } else if (event.type === 'snapshot') {
      this.version = event.version;
      const { devices, autofocus, triggers, centering, exposure_runs: exposureRuns, guiding, director, safety } = event;
      this.set({ run, loaded: true, devices, autofocus, triggers, centering, polar: event.polar ?? null, survey: event.survey ?? null, exposureRuns, recovery: event.recovery, automationHold: event.automation_hold ?? null, routines: event.routines, cameraLoops: event.camera_loops ?? [], guideDarks: event.guide_darks ?? { items: [], job: null, problem: null }, offsets: event.offsets ?? [], sequences: event.sequences ?? [], siteConfigured: !!event.site_configured, guiding, director, safety });
      void this.loadJournal();
      return;
    } else if (event.version > this.version) {
      // After a snapshot sent because this client fell behind, the stream
      // may still carry changes older than the snapshot.
      if (event.type === 'autofocus') {
        this.set({ autofocus: event.run });
      } else if (event.type === 'autofocus_triggers') {
        this.set({ triggers: event.triggers });
      } else if (event.type === 'pointing_survey') {
        this.set({ survey: event.survey });
      } else if (event.type === 'polar_alignment') {
        this.set({ polar: event.polar });
      } else if (event.type === 'centering') {
        this.set({ centering: event.centering });
      } else if (event.type === 'sequences') {
        this.set({ sequences: event.sequences });
      } else if (event.type === 'guide_darks') {
        this.set({ guideDarks: event.library });
      } else if (event.type === 'recovery') {
        this.set({ recovery: event.report });
      } else if (event.type === 'automation') {
        this.set({ automationHold: event.hold });
      } else if (event.type === 'camera_loop') {
        const others = this.state.cameraLoops.filter(p => p.request.camera !== event.preview.request.camera);
        this.set({ cameraLoops: [...others, event.preview] });
      } else if (event.type === 'exposure_run') {
        const others = this.state.exposureRuns.filter((r) => r.request.camera !== event.run.request.camera);
        this.set({ exposureRuns: [...others, event.run] });
      } else if (event.type === 'guiding') {
        this.set({ guiding: event.guiding });
      } else if (event.type === 'director') {
        this.set({ director: event.director });
      } else if (event.type === 'safety') {
        this.set({ safety: event.safety });
      } else if (event.type === 'guide_step') {
        const { guiding } = this.state;
        if (guiding) {
          const steps = [...guiding.steps, event.step].slice(-STEPS_KEPT);
          this.set({ guiding: { ...guiding, steps, rms: event.rms } });
        }
      } else {
        const { device } = event;
        const known = this.state.devices.some((d) => d.id === device.id);
        this.set({
          devices: known
            ? this.state.devices.map((d) => (d.id === device.id ? device : d))
            : [...this.state.devices, device],
        });
      }
    }
    this.version = Math.max(this.version, event.version);
  }

  private addEntries(entries: JournalEntry[]) {
    const bySeq = new Map(this.state.journal.map((e) => [e.seq, e]));
    for (const entry of entries) bySeq.set(entry.seq, entry);
    const journal = [...bySeq.values()].sort((a, b) => b.seq - a.seq).slice(0, JOURNAL_KEPT);
    this.set({ journal });
  }

  /** The stream carries only new entries; the ones before the snapshot
   *  come from the journal itself. */
  private async loadJournal() {
    try {
      const source = this.source;
      const entries = await getJournal(100);
      if (source && source === this.source) this.addEntries(entries);
    } catch {
      // The next snapshot tries again.
    }
  }
}
