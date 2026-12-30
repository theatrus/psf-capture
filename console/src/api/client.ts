import type {
  AlertStatus,
  CopyAction,
  RecoveryReport,
  AutomationState,
  PausePolicy, ReleasePolicy, PolicyHold, ReserveDevice, ReleaseDevice, DeviceReservation,
  AutofocusRequest,
  BacklashRequest,
  AutofocusRun,
  OffsetCommand,
  FocusFilePage, FocusFileCommand, FocusCleanup,
  AutofocusTriggers,
  Centering,
  CenteringRequest,
  DeviceCommand,
  DeviceId,
  DeviceSummary,
  DirectorPairing,
  DirectorSettings,
  UploadLimit,
  DirectorState,
  PlanChange,
  ExposureRequest,
  RunAction,
  RunCheck,
  CameraLoop,
  LoopRequest,
  RigReport,
  RoutineBook, RoutineRun, RoutineState, InvokeRoutine,
  TimingReport,
  SavedSequence,
  SavedCapture,
  CaptureCheck,
  StackPreview,
  ExposureRun,
  VerifyAngle,
  FlipCommand,
  PolarCommand,
  PointingSurvey,
  SurveyReview,
  SurveyCommand,
  SurveyRequest,
  PolarAlignment,
  FlipReport,
  RefractionRequest,
  RefractionReport,
  FoundEquipment,
  FoundDriver,
  Discovery,
  DriverDialog,
  GuideRequest,
  AssistantRequest,
  GuideDarks,
  GuideDarkAction,
  GuideView,
  Guiding,
  Health,
  JournalEntry,
  LiveAccess,
  LiveStatus,
  PairingCode,
  PlanStart, NightlyCommand,
  SafetyDrill,
  SafetyOverride,
  SafetySettings,
  SafetySource,
  SafetyState,
  FollowCheck,
  RoofCheck,
  SafetyTest,
  Session,
  SignedInDevice,
  Setup,
  SetupState, SetupProfiles, ProfileEdit, ProfileSwitch,
  SignIn,
  Target,
} from './types';

const SESSION = '/session';

// Relative to the page, so a proxy may serve the console under any path.
const API = 'api/v1';

/** Live may be mounted below a path prefix on Guard's own origin. */
export const liveRig = () =>
  window.location.pathname.match(/\/capture\/rigs\/([a-f0-9-]{36})\/(?:index\.html)?$/)?.[1];

interface Envelope<T> {
  success: boolean;
  data: T | null;
  error: string | null;
  code?: string;
}

/** What the daemon said when a call did not succeed. */
export class ApiError extends Error {
  /** `rejected`, `failed`, `aborted`, `lost` or `uncertain` for a device
   *  call, and `unreachable` when no answer came. */
  readonly code: string;

  constructor(code: string, message: string) {
    super(message);
    this.name = 'ApiError';
    this.code = code;
  }
}

async function request<T>(path: string, init?: RequestInit): Promise<T> {
  let body: Envelope<T>;
  try {
    const response = await fetch(`${API}${path}`, init);
    body = (await response.json()) as Envelope<T>;
  } catch {
    // The request may have arrived before the link dropped, so this must
    // not read as "nothing happened".
    throw new ApiError(
      'unreachable',
      init?.method === 'POST' && !path.startsWith(SESSION)
        ? 'No response. The command may have run. Check the device before retrying.'
        : 'No response from daemon.',
    );
  }
  if (!body.success) throw new ApiError(body.code ?? 'failed', body.error ?? 'Request failed.');
  return body.data as T;
}

const device = (id: DeviceId) => `/devices/${encodeURIComponent(id)}`;

export const getStack = (id: number, signal: AbortSignal) =>
  request<StackPreview>(`/captures/${id}/stack`, { cache: 'no-store', signal });
export const checkCapture = (id: number) => request<CaptureCheck>(`/captures/${id}/check`, { cache: 'no-store' });
export const getCapture = (id: number) => request<SavedCapture>(`/captures/${id}`);
export const captureUrl = (id: number) => `${API}/captures/${id}/preview`;

export type CaptureRow = JournalEntry & { uploaded_at_ms?: number };

export function listCaptures(camera?: DeviceId, before?: number, limit = 30) {
  const query = new URLSearchParams({ limit: String(limit) });
  if (camera) query.set('camera', camera);
  if (before) query.set('before', String(before));
  return request<CaptureRow[]>(`/captures?${query}`);
}

export const EVENTS_URL = `${API}/events`;

function routineAction<T>(path: string, body: unknown, method = 'POST') {
  return request<T>('/routines' + path, {
    method, headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body),
  });
}
export const getRoutines = () => request<RoutineState>('/routines');
export const saveRoutines = (book: RoutineBook) => routineAction<RoutineState>('', book, 'PUT');
export const checkRoutines = (book: RoutineBook) => routineAction<RoutineState>('/check', book);
export const runRoutine = (choice: InvokeRoutine) => routineAction<RoutineRun>('/start', choice);
export const cancelRoutine = (id: string) => routineAction<RoutineRun>('/cancel', { id });
export const reviewRoutine = (id: string) => routineAction<RoutineRun>('/ack', { id });

export const getTimings = (setup?: number) => request<TimingReport>(setup == null ? '/timings' : `/timings?setup=${setup}`);
export const getEvent = async (seq: number) => {
  const [entry] = await request<JournalEntry[]>(`/journal?limit=1&before=${seq + 1}`);
  if (entry?.seq !== seq) throw new Error('Event unavailable');
  return entry;
};
export const getReport = () => request<RigReport>('/report');

/** Who this browser is to the daemon. */
export const getSession = () => request<Session>(SESSION);
export const listSessions = () => request<SignedInDevice[]>('/session/devices');
export const endSession = (id: string) =>
  request<SignedInDevice[]>('/session/devices/' + encodeURIComponent(id), { method: 'DELETE' });

export const signIn = (who: SignIn) =>
  request<Session>(SESSION, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(who),
  });

/** A code that signs one other device in as this one is. */
export const makePairingCode = () => request<PairingCode>(`${SESSION}/pairing`, { method: 'POST' });

export const signOut = () => request<null>(SESSION, { method: 'DELETE' });

export const getRecovery = (signal?: AbortSignal) => request<RecoveryReport>('/recovery', { signal, cache: 'no-store' });
export const checkRecovery = (session: string, review?: string) =>
  request<RecoveryReport>(review ? '/recovery/confirm' : '/recovery/check', {
    method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ session, review }),
  });

export const getAlertStatus = () => request<AlertStatus>('/alerts');
export const sendTestAlert = () => request<AlertStatus>('/alerts/test', { method: 'POST' });

export const getHealth = () => request<Health>('/health');

export const getJournal = (limit: number) => request<JournalEntry[]>(`/journal?limit=${limit}`);

export const sendCommand = (id: DeviceId, command: DeviceCommand) =>
  request<DeviceSummary>(`${device(id)}/commands`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(command),
  });

/** Answers once the run has started; the stream carries the rest. */
export const startAutofocus = (wanted: AutofocusRequest) =>
  request<AutofocusRun>('/autofocus', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(wanted),
  });

export const measureBacklash = (wanted: BacklashRequest) =>
  request<AutofocusRun>('/autofocus/backlash', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(wanted),
  });

export interface LocalCopies {
  keep_days: number | null;
  interrupted: { issued: number; ticket: string; at_ms: number } | null;
  entries: { issued: number; file: string; bytes: number; uploaded_at_ms: number; problem: string | null }[];
  next: number | null;
  review: string | null;
  removed: number;
  bytes: number;
  outcome: CopyAction | null;
}

export type CopyCommand =
  | { action: 'policy'; days: number }
  | { action: 'review'; after: number }
  | { action: 'remove'; review: string; issued: number[] }
  | { action: 'recheck'; ticket: string };

export const localCopies = (command?: CopyCommand) =>
  request<LocalCopies>('/storage', command ? {
    method: 'POST', headers: { 'content-type': 'application/json' },
    body: JSON.stringify(command),
  } : { cache: 'no-store' });

export const focusFiles = (before?: number) =>
  request<FocusFilePage>(before == null ? '/autofocus/files' : `/autofocus/files?before=${before}`);

export const manageFocusFiles = (command: FocusFileCommand) =>
  request<FocusCleanup>('/autofocus/files', {
    method: 'POST', headers: { 'content-type': 'application/json' },
    body: JSON.stringify(command),
  });

export const setOffsets = (wanted: OffsetCommand) =>
  request<AutofocusRun | null>('/autofocus/offsets', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(wanted),
  });

/** Ends the run and has the focuser go back to where it started. */
export const cancelAutofocus = () => request<null>('/autofocus/cancel', { method: 'POST' });

/** Sets when one camera's runs start by themselves. Returns every camera's. */
export const setTriggers = (wanted: AutofocusTriggers) =>
  request<AutofocusTriggers[]>('/autofocus/triggers', {
    method: 'PUT',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(wanted),
  });

/** What a name may mean, the likeliest first. */
export const findTargets = (name: string) => request<Target[]>(`/targets?name=${encodeURIComponent(name)}`);

/** Answers once the mount is about to slew; the stream carries the rest. */
export const startCentering = (wanted: CenteringRequest) =>
  request<Centering>('/centering', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(wanted),
  });

export const verifyAngle = (measurement: VerifyAngle) =>
  request<null>('/centering/verify', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(measurement),
  });

export const reviewSurvey = (id: string, exclude: number[]) => {
  const query = new URLSearchParams({ id, exclude: exclude.join(',') });
  return request<SurveyReview>(`/survey/model?${query}`, { cache: 'no-store' });
};

export const previewSurvey = (body: SurveyRequest) =>
  request<PointingSurvey>('/survey/check', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(body),
  });

export const changeSurvey = (body: SurveyCommand) =>
  request<PointingSurvey>('/survey', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(body),
  });

export const alignPolar = (command: PolarCommand) =>
  request<PolarAlignment>('/polar', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(command),
  });

export const estimateRefraction = (check: RefractionRequest) =>
  request<RefractionReport>('/refraction', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(check),
  });

export const rehearseFlip = (command: FlipCommand) =>
  request<FlipReport>('/flip', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(command),
  });

/** Ends the centring under way and stops the mount. */
export const cancelCentering = () => request<null>('/centering/cancel', { method: 'POST' });

/** Answers once it is about to look for a star; the stream carries the
 *  rest. */
export const startGuiding = (wanted: GuideRequest) =>
  request<Guiding>('/guiding', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(wanted),
  });

export const startAssistant = (wanted: AssistantRequest) =>
  request<Guiding>('/guiding/assistant', {
    method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(wanted),
  });

export const guideDarkUrl = (id: number) => `${API}/guiding/darks/${id}/preview`;
export const editGuideDarks = (action: GuideDarkAction) =>
  request<GuideDarks>('/guiding/darks', {
    method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(action),
  });

export const guideView = (camera: DeviceId, signal: AbortSignal) =>
  request<GuideView>(`/guiding/star/${encodeURIComponent(camera)}`, { signal, cache: 'no-store' });

export const stopGuiding = () => request<null>('/guiding/stop', { method: 'POST' });

/** Moves the guide star's place at random, by up to so many pixels along
 *  each axis. */
export const dither = (pixels: number) =>
  request<null>('/guiding/dither', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ pixels }),
  });

export const startLoop = (wanted: LoopRequest) =>
  request<CameraLoop>('/loops', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(wanted),
  });

export const endLoop = (camera: DeviceId) =>
  request<CameraLoop>(`/loops/${encodeURIComponent(camera)}`, { method: 'DELETE' });

/** Check equipment and limits without taking a turn. */
export const checkExposures = (wanted: ExposureRequest) =>
  request<RunCheck>('/exposures/check', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(wanted),
  });

/** Answers once the run has started; the stream carries the rest. */
export const startExposures = (wanted: ExposureRequest) =>
  request<ExposureRun>('/exposures', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(wanted),
  });

export const saveSequence = (sequence: SavedSequence) =>
  request<SavedSequence[]>('/sequences', {
    method: 'PUT',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(sequence),
  });

export const deleteSequence = (name: string) =>
  request<SavedSequence[]>(`/sequences/${encodeURIComponent(name)}`, { method: 'DELETE' });

const actionQueue = (camera: DeviceId) => `/exposures/${encodeURIComponent(camera)}/action`;

export const queueRunAction = (camera: DeviceId, action: RunAction) =>
  request<ExposureRun>(actionQueue(camera), {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(action),
  });

export const removeRunAction = (camera: DeviceId) =>
  request<ExposureRun>(actionQueue(camera), { method: 'DELETE' });

const focusQueue = (camera: DeviceId) => `/exposures/${encodeURIComponent(camera)}/focus`;

export const queueAutofocus = (wanted: AutofocusRequest) =>
  request<ExposureRun>(focusQueue(wanted.camera), {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(wanted),
  });

export const removeQueuedAutofocus = (camera: DeviceId) =>
  request<ExposureRun>(focusQueue(camera), { method: 'DELETE' });

const exposures = (camera: DeviceId, what: 'pause' | 'resume' | 'step' | 'end') =>
  request<ExposureRun>(`/exposures/${encodeURIComponent(camera)}/${what}`, { method: 'POST' });

/** Pauses a camera's run once the frame under way is done. */
export const pauseExposures = (camera: DeviceId) => exposures(camera, 'pause');

/** Goes on with a run, or takes back a pause or an end that has yet to come. */
export const resumeExposures = (camera: DeviceId) => exposures(camera, 'resume');

/** Take one scheduled frame and return to pause. */
export const stepExposure = (camera: DeviceId) => exposures(camera, 'step');

/** Ends a camera's run once the frame under way is done. */
export const endExposures = (camera: DeviceId) => exposures(camera, 'end');

/** Which equipment the rig has. */
export const getSetup = () => request<SetupState>('/setup');
export const getSetupProfiles = () => request<SetupProfiles>('/setup/profiles');
export const editSetupProfile = (edit: ProfileEdit) =>
  request<SetupProfiles>('/setup/profiles', {
    method: 'PUT', headers: { 'content-type': 'application/json' }, body: JSON.stringify(edit),
  });
export const switchSetupProfile = (choice: ProfileSwitch) =>
  request<SetupState>('/setup/switch', {
    method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(choice),
  });

/** Changes it. The daemon then connects the new rig, which the stream tells
 *  after it was cut. */
export const changeSetup = (wanted: Setup) =>
  request<SetupState>('/setup', {
    method: 'PUT',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(wanted),
  });

/** Looks for equipment that is connected to the daemon's computer. */
export const driverDialog = (wanted: DriverDialog) =>
  request<boolean>('/setup/dialog', {
    method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(wanted),
  });

export const discoverDrivers = (wanted: Discovery) =>
  request<FoundDriver[]>('/setup/discover', {
    method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(wanted),
  });

export const findEquipment = () => request<FoundEquipment>('/setup/search', { method: 'POST' });

export const getLiveAccess = () => request<LiveStatus>('/live');
export const setLiveAccess = (wanted: LiveAccess) =>
  request<LiveStatus>('/live', {
    method: 'PUT', headers: { 'content-type': 'application/json' }, body: JSON.stringify(wanted),
  });

/** Pairs the rig with a PSF Guard, with a code from there. */
export const pairDirector = (wanted: DirectorPairing) =>
  request<DirectorState>('/director/pair', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(wanted),
  });

/** Has the rig forget the PSF Guard it is paired with. */
export const unpairDirector = () => request<DirectorState>('/director/unpair', { method: 'POST' });

/** Asks PSF Guard for the plan now. */
export const refreshDirector = () => request<DirectorState>('/director/refresh', { method: 'POST' });

/** Carries the plan out, for one night. */
export const startPlan = (how: PlanStart) =>
  request<DirectorState>('/director/start', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(how),
  });

export const scheduleNights = (input: NightlyCommand) =>
  request<DirectorState>('/director/nightly', {
    method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(input),
  });

export const reserveDevice = (input: ReserveDevice) =>
  request<DeviceReservation>('/automation/reservations', {
    method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(input),
  });
export const releaseDevice = (input: ReleaseDevice) =>
  request<null>('/automation/reservations/release', {
    method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(input),
  });
export const pausePolicy = (input: PausePolicy) =>
  request<PolicyHold[]>('/automation/policies', {
    method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(input),
  });
export const releasePolicy = (input: ReleasePolicy) =>
  request<PolicyHold[]>('/automation/policies/release', {
    method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(input),
  });
export const holdAutomation = (interrupt: boolean) =>
  request<AutomationState>('/automation/hold', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ interrupt }),
  });

export const releaseAutomation = (since_ms: number) =>
  request<AutomationState>('/automation/release', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ since_ms }),
  });

/** The sources with their addresses. Only for who may change them. */
export const getSafetySettings = () => request<SafetySettings>('/safety/settings');

export const setSafety = (wanted: SafetySettings) =>
  request<SafetyState>('/safety/settings', {
    method: 'PUT',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(wanted),
  });

/** Asks a source once, which counts for nothing. */
export const testSafety = (source: SafetySource) =>
  request<SafetyTest>('/safety/test', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(source),
  });

/** Answers for a source for some minutes, or no longer for 0. */
export const overrideSafety = (wanted: SafetyOverride) =>
  request<SafetyState>('/safety/override', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(wanted),
  });

export const checkFollow = (dome: string) =>
  request<FollowCheck>('/safety/follow/check', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ dome }),
  });

export const changeFollow = (dome: string, action: 'end' | 'clear' | 'start', confirmation?: string) =>
  request<SafetyState>('/safety/follow' + (action === 'start' ? '' : '/' + action), {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ dome, confirmation }),
  });

export const checkRoof = (roof: string) =>
  request<RoofCheck>('/safety/open/check', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ roof }),
  });

export const openRoof = ({ roof, confirmation }: RoofCheck) =>
  request<SafetyState>('/safety/open', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ roof, confirmation }),
  });

/** Parks the mount and closes the roof. It goes on after the answer. */
export const closeRoof = () => request<SafetyState>('/safety/close', { method: 'POST' });

/** Ends all work, does the same, and ends the cooling. */
export const shutDown = () => request<SafetyState>('/safety/shutdown', { method: 'POST' });

/** Has a source count as unsafe until all that it asks for is done. */
export const drillSafety = (wanted: SafetyDrill) =>
  request<SafetyState>('/safety/drill', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(wanted),
  });

/** Stops that, once the frame under way is done. */
export const pausePlan = () => request<DirectorState>('/director/pause', { method: 'POST' });
export const resumePlan = () => request<DirectorState>('/director/resume', { method: 'POST' });
export const queuePlanAction = (change: PlanChange) =>
  request<DirectorState>('/director/action', {
    method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(change),
  });
export const removePlanAction = () => request<DirectorState>('/director/action', { method: 'DELETE' });
export const queuePlanFocus = (sweep: AutofocusRequest) =>
  request<DirectorState>('/director/focus', {
    method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(sweep),
  });
export const removePlanFocus = () => request<DirectorState>('/director/focus', { method: 'DELETE' });
export const stopPlan = () => request<DirectorState>('/director/stop', { method: 'POST' });

export const setUploadLimit = (limit: UploadLimit) =>
  request<DirectorState>('/director/upload-limit', {
    method: 'PUT',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(limit),
  });

/** Sets what plans need to know of the rig. */
export const setDirector = (wanted: DirectorSettings) =>
  request<DirectorState>('/director/settings', {
    method: 'PUT',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(wanted),
  });

/** Stops every mount and focuser and ends every exposure. Fails unless all
 *  of those devices confirmed it. */
export const stopMotion = () => request<DeviceId[]>('/stop', { method: 'POST' });

/** A frame's preview. The run is in the name because sequences start again
 *  with the daemon. */
export const frameUrl = (id: DeviceId, run: string, sequence: number) =>
  `${API}${device(id)}/frames/${run}-${sequence}`;
