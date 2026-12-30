import type {
  AutofocusReason,
  AutofocusStage,
  AutofocusTriggers,
  CenteringStage,
  PolarAlignment,
  StarProfile,
  PointingSurvey,
  DeviceCommand,
  ExposureRun,
  ExposureStage,
  ExposureStep,
  GuideStage, PositionIssue, JournalRecord, CommandActor, RunPolicy, TimedStep, StepTime,
} from './api/types';

export const positionIssue: Record<PositionIssue, string> = {
  restarted: 'Mount interrupted',
  connection_lost: 'Mount disconnected',
  motion_uncertain: 'Motion unconfirmed',
  conflicting_readings: 'Conflicting readings',
};

export const starProfiles: Record<StarProfile, string> = {
  standard: 'Standard', widefield: 'Wide field', longfocal: 'Long focal length',
};

const two = (n: number) => String(n).padStart(2, '0');

/** Hours of right ascension, as `5h 35m 17s`, or `5h 35m 17.3s` with one digit. */
export function hms(hours: number, digits = 0): string {
  const parts = 10 ** digits;
  const t = Math.round((((hours % 24) + 24) % 24) * 3600 * parts) % (86_400 * parts);
  const seconds = ((t / parts) % 60).toFixed(digits).padStart(digits ? digits + 3 : 2, '0');
  const minutes = Math.floor(t / parts / 60);
  return `${Math.floor(minutes / 60)}h ${two(minutes % 60)}m ${seconds}s`;
}

/** Degrees of declination, as `−5° 23′ 28″`. */
export function dms(degrees: number): string {
  const t = Math.round(Math.abs(degrees) * 3600);
  const sign = degrees < 0 && t > 0 ? '−' : '+';
  return `${sign}${Math.floor(t / 3600)}° ${two(Math.floor(t / 60) % 60)}′ ${two(t % 60)}″`;
}

/** An angle as people type and paste it: `5.588`, `5 35 17.3`, `5:35:17.3`
 *  or `5h 35m 17.3s`. Null if it is none, or has another unit. */
function sexagesimal(text: string, unit: string): number | null {
  const number = String.raw`(\d+(?:\.\d*)?)\s*`;
  const form = new RegExp(
    String.raw`^([+\-−–]?)\s*${number}(?:[${unit}:]|\s|$)\s*(?:${number}(?:[m'′’:]|\s|$)\s*(?:${number}(?:s|"|″|”|'')?\s*)?)?$`,
    'i',
  );
  const match = form.exec(text.trim());
  if (!match) return null;
  const [, sign, ...parts] = match;
  const given = parts.filter((p) => p !== undefined);
  // only the last may have a fraction, and 60 minutes are an hour
  if (given.slice(0, -1).some((p) => p.includes('.')) || given.slice(1).some((p) => Number(p) >= 60)) return null;
  const size = given.reduce((sum, p, i) => sum + Number(p) / 60 ** i, 0);
  return sign && sign !== '+' ? -size : size;
}

/** Right ascension in hours. Null if the text is none. */
export function parseRightAscension(text: string): number | null {
  const hours = sexagesimal(text, 'h');
  return hours !== null && hours >= 0 && hours < 24 ? hours : null;
}

/** Declination in degrees. Null if the text is none. */
export function parseDeclination(text: string): number | null {
  const degrees = sexagesimal(text, 'd°');
  return degrees !== null && Math.abs(degrees) <= 90 ? degrees : null;
}

/** A small angle in arcseconds, in the unit that suits it: `12″`, `3.1′` or `1.52°`. */
export function angle(arcsec: number): string {
  if (arcsec < 59.5) return `${arcsec.toFixed(0)}″`;
  if (arcsec < 3597) return `${(arcsec / 60).toFixed(1)}′`;
  return `${(arcsec / 3600).toFixed(2)}°`;
}

/** A snake_case name from the API, as words. */
export function words(name: string): string {
  const text = name.replaceAll('_', ' ');
  return text.charAt(0).toUpperCase() + text.slice(1);
}

/** Compact command details for both the journal and live device cards. */
export function commandText(sent: DeviceCommand): string {
  switch (sent.command) {
    case 'retry_save':
      return `Retry save · #${sent.issued}`;
    case 'expose':
      return `${words(sent.image_type)} · ${sent.seconds} s${sent.save ? '' : ' · Unsaved'}`;
    case 'slew':
      return `Slew · RA ${sent.ra_hours} h · Dec ${sent.dec_degrees}°`;
    case 'cool':
      return `Cool to ${sent.target_c} °C`;
    case 'set_camera':
      return [sent.gain !== null && `Gain ${sent.gain}`, sent.offset !== null && `Offset ${sent.offset}`]
        .filter(Boolean).join(' · ') || 'Set camera';
    case 'tracking':
      return sent.enabled ? 'Start tracking' : 'Stop tracking';
    case 'move_focuser':
      return `Move to ${sent.position}`;
    case 'power':
      return `#${sent.id} ${sent.name} · ${sent.enabled ? 'On' : 'Off'}`;
    case 'cover':
      return sent.open ? 'Open cover' : 'Close cover';
    case 'lamp':
      return sent.brightness ? `Lamp · ${sent.brightness}` : 'Lamp off';
    case 'rotate':
      return `Rotate to ${sent.degrees.toFixed(2)}°`;
    case 'select_filter':
      return `Filter slot ${sent.slot}`;
    case 'pulse_guide':
      return `Pulse ${sent.direction} · ${sent.milliseconds} ms`;
    default:
      return words(sent.command);
  }
}

export const focusEnded = ({ stage }: AutofocusStage) => ['focused', 'measured', 'calibrated', 'failed', 'cancelled', 'stopped'].includes(stage);

/** Where an autofocus run stands, and the notice it deserves. */
export function focusStage(at: AutofocusStage): { text: string; tone?: 'good' | 'error' } {
  const left = (position: number | null) => (position === null ? '' : ` Position ${position}.`);
  switch (at.stage) {
    case 'starting':
      return { text: 'Measuring stars' };
    case 'measuring':
      return { text: `Measuring at ${at.position}` };
    case 'checking':
      return { text: `Checking focus at ${at.position}` };
    case 'calibrated':
      return { text: 'Test complete' };
    case 'measured':
      return { text: `Offset ${at.steps} steps · Scatter ${at.scatter.toFixed(1)}`, tone: 'good' };
    case 'switching':
      return { text: `Switching to ${at.filter}` };
    case 'settling_guide':
      return { text: 'Settling guider' };
    case 'returning':
      return { text: 'Restoring position' };
    case 'focused':
      return { text: `Focused at ${at.position} · HFR ${at.hfr.toFixed(2)} px`, tone: 'good' };
    case 'failed':
      return { text: `Autofocus failed. ${at.reason}.${left(at.position)}`, tone: 'error' };
    case 'cancelled':
      return { text: `Cancelled.${left(at.position)}` };
    case 'stopped':
      return { text: `Stopped. Verify focus.${left(at.position)}`, tone: 'error' };
  }
}

/** What triggered autofocus. */
export function focusReason(why: AutofocusReason): string {
  switch (why.reason) {
    case 'requested':
      return 'Focus next';
    case 'no_run':
      return 'No prior focus';
    case 'filter':
      return why.from === null ? `Filter ${why.to}` : `Filter ${why.from} → ${why.to}`;
    case 'temperature':
      return `Temperature ${why.from.toFixed(1)} → ${why.to.toFixed(1)} °C`;
    case 'time':
      return `${why.minutes} min elapsed`;
    case 'hfr_limit':
      return why.measured_px == null ? `Check HFR · ${why.limit_px} px` : `HFR ${why.measured_px.toFixed(2)} > ${why.limit_px} px`;
    case 'hfr':
      return `HFR ${why.from.toFixed(2)} → ${why.to.toFixed(2)} px`;
  }
}

/** What starts a run by itself, as a list. Empty if nothing does. */
export function triggerList({ filter, degrees, minutes, hfr_percent, hfr_limit_px, thermal }: AutofocusTriggers): string {
  return [
    filter && 'Filter change',
    thermal && `${thermal.steps_per_c} steps/°C`,
    degrees !== null && `${degrees} °C`,
    minutes !== null && `${minutes} min`,
    hfr_percent !== null && `HFR +${hfr_percent}%`,
    hfr_limit_px != null && `HFR limit ${hfr_limit_px} px`,
  ]
    .filter(Boolean)
    .join(', ');
}

export const surveyActive = (s: PointingSurvey | null) =>
  s && (s.stage.stage === 'slewing' || s.stage.stage === 'solving') ? s : null;

export function surveyStatus(s: PointingSurvey) {
  const stage = s.stage;
  const total = s.points.filter(p => !p.blocked).length;
  if (stage.stage === 'failed') return { now: 'Failed', next: stage.reason };
  if (stage.stage === 'stopped') return { now: 'Stopped', next: null };
  if (stage.stage === 'done') return { now: 'Complete', next: null };
  if (stage.stage === 'preview') return { now: total + ' clear', next: null };
  const i = s.points.slice(0, stage.point).filter(p => !p.blocked).length;
  return stage.stage === 'slewing'
    ? { now: `Slew ${i}/${total}`, next: `Solve · ${s.request.seconds} s` }
    : { now: `Solve ${i}/${total}`, next: i < total ? `Slew ${i + 1}/${total}` : 'Report' };
}

export const polarActive = (p: PolarAlignment | null) =>
  !!p && !['done', 'stopped', 'failed'].includes(p.stage.stage);

export const centeringEnded = ({ stage }: CenteringStage) => stage !== 'slewing' && stage !== 'looking' && stage !== 'rotating';

/** Where a centring stands, and the notice it deserves. */
export function centeringStage(at: CenteringStage): { text: string; tone?: 'good' | 'error' } {
  switch (at.stage) {
    case 'slewing':
      return { text: 'Slewing' };
    case 'looking':
      return { text: 'Checking alignment' };
    case 'rotating':
      return { text: `${at.manual ? 'Turn camera' : 'Rotating'} · ${at.by > 0 ? '+' : ''}${at.by.toFixed(2)}°` };
    case 'centered':
      return { text: `Centred · ${angle(at.off_arcsec)} offset`, tone: 'good' };
    case 'failed':
      return { text: `Centring failed. ${at.reason}.`, tone: 'error' };
    case 'cancelled':
      return { text: 'Cancelled. Mount stopped.' };
    case 'stopped':
      return { text: 'Centring stopped', tone: 'error' };
  }
}

/** A time to wait or work, such as `45 s`, `12 min` or `1 h 40 min`. */
export function duration(seconds: number): string {
  if (seconds < 90) return `${Number(seconds.toFixed(1))} s`;
  const minutes = Math.round(seconds / 60);
  const [h, min] = [Math.floor(minutes / 60), minutes % 60];
  return [h > 0 && `${h} h`, min > 0 && `${min} min`].filter(Boolean).join(' ');
}

/** The moment nearest to now at which something at a right ascension (J-now)
 *  is on the meridian, where it was 0 h local sidereal time at `zero`. */
export function meridianAt(raHours: number, zero: number, now: number): number {
  const day = 86_164_090.5;
  const at = zero + (raHours / 24) * day;
  return at + Math.round((now - at) / day) * day;
}

export const runEnded = ({ stage }: ExposureStage) => stage === 'done' || stage === 'ended' || stage === 'limited';

/** Short exposure labels. The details and original image keep full precision. */
export function exposureTime(seconds: number): string {
  if (seconds > 0 && seconds < 0.001) return `${Number((seconds * 1e6).toPrecision(3))} µs`;
  return `${Number(seconds.toFixed(3))} s`;
}

/** How many frames a run has on the disk. */
export const runTaken = ({ taken }: Pick<ExposureRun, 'taken'>) => taken.reduce((sum, n) => sum + n, 0);

/** The frames a run still has to take, and how long they expose for. */
export function runLeft({ request: { steps, rounds }, taken }: Pick<ExposureRun, 'request' | 'taken'>) {
  const left = steps.map((s, i) => s.count * rounds - taken[i]);
  return {
    frames: left.reduce((sum, n) => sum + n, 0),
    seconds: steps.reduce((sum, s, i) => sum + s.seconds * left[i], 0),
  };
}

/** The step a run's next frame is of, as the daemon goes through them. */
export function nextStep(run: ExposureRun): number | null {
  const { steps } = run.request;
  let left = runTaken(run) % steps.reduce((sum, s) => sum + s.count, 0);
  if (runLeft(run).frames === 0) return null;
  return steps.findIndex((s) => (left -= s.count) < 0);
}

/** A run's step, such as `Ha, 300 s` or `Dark, 60 s`. */
export const stepName = ({ filter, seconds, image_type, settings, auto_flat }: ExposureStep) =>
  [filter, image_type === 'light' && filter ? null : words(image_type), auto_flat ? `${auto_flat.target_adu} ADU` : `${seconds} s`, auto_flat?.brightness != null && `Lamp ${auto_flat.brightness}`, auto_flat?.rotation != null && `${auto_flat.rotation}°`, settings?.bin && `${settings.bin}×${settings.bin}`].filter(Boolean).join(', ');

/** Where an exposure run stands, and the notice it deserves. */
export function runStage(at: ExposureStage): { text: string; tone?: 'good' | 'warning' } {
  switch (at.stage) {
    case 'running':
      return { text: 'Capturing' };
    case 'pausing':
      return { text: 'Pausing after this frame' };
    case 'ending':
      return { text: 'Ending after this frame' };
    case 'retrying': {
      const when = new Date(at.at_ms).toLocaleTimeString();
      return { text: `Frame failed. Retry at ${when}. ${at.reason}`, tone: 'warning' };
    }
    case 'dithering':
      return { text: 'Dithering' };
    case 'finding_flat':
      return { text: at.previous_adu == null ? `Test flat · ${exposureTime(at.seconds)}` : `Flat · ${exposureTime(at.seconds)} · Last ${at.previous_adu} ADU` };
    case 'cooling':
      return { text: `Cooling · timeout ${new Date(at.until_ms).toLocaleTimeString()}` };
    case 'awaiting_flip':
      return { text: `Meridian flip at ${new Date(at.at_ms).toLocaleTimeString()}` };
    case 'paused':
      if (at.reason === 'The daemon stopped during the run') return { text: 'Paused · Restart', tone: 'warning' };
      return at.reason === null ? { text: 'Paused' } : { text: `Paused. ${at.reason}`, tone: 'warning' };
    case 'done':
      return { text: 'Run complete', tone: 'good' };
    case 'ended':
      return { text: 'Ended early' };
    case 'limited':
      return { text: `Ended · ${at.reason}` };
  }
}

export const guideEnded = ({ stage }: GuideStage) => ['ended', 'stopped', 'held', 'failed'].includes(stage);

/** Where guiding stands, and the notice it deserves. */
export function guideStage(at: GuideStage): { text: string; tone?: 'good' | 'warning' | 'error' } {
  switch (at.stage) {
    case 'starting':
      return { text: 'Finding star' };
    case 'calibrating':
      return { text: `Calibrating ${at.direction}${at.step > 0 ? `, step ${at.step}` : ''}` };
    case 'settling':
      return { text: 'Settling' };
    case 'guiding':
      return { text: 'Guiding', tone: 'good' };
    case 'focusing':
      return { text: 'Focus hold', tone: 'warning' };
    case 'measuring':
      return { text: 'Measuring drift' };
    case 'backlash':
      return { text: 'Testing backlash', tone: 'warning' };
    case 'star_lost':
      return { text: 'Star lost. Searching…', tone: 'warning' };
    case 'held':
      return { text: at.reason, tone: 'warning' };
    case 'ended':
      return { text: 'Guiding ended' };
    case 'stopped':
      return { text: 'Guiding stopped by Stop' };
    case 'failed':
      return { text: `Guiding failed. ${at.reason}.`, tone: 'error' };
  }
}

/** A distance on the guide camera: in arcseconds if its scale is known. */
export const guideDistance = (pixels: number, scale: number | null): string =>
  `${(pixels * (scale ?? 1)).toFixed(2)}${scale ? '″' : ' px'}`.replace('-', '−');

export const stepNames: Record<TimedStep, string> = {
  slew_settle: 'Slew + settle', center: 'Center', filter_change: 'Filter change',
  focus_move: 'Focus move', focus_speed: 'Focus speed', rotate: 'Rotate',
  readout: 'Readout', save: 'Save', capture_overhead: 'Light overhead', dither: 'Dither', autofocus: 'Autofocus',
};

export function measured({ step, value }: StepTime) {
  if (step === 'focus_speed') return value.toLocaleString(undefined, { maximumFractionDigits: 1 }) + ' steps/s';
  if (value >= 1000) return +(value / 1000).toFixed(2) + ' s';
  return value > 0 && value < 0.01 ? '<0.01 ms' : +value.toFixed(value < 10 ? 2 : 1) + ' ms';
}

export const ruleNames: Record<RunPolicy, string> = {
  autofocus: 'Autofocus', filter: 'Filter AF', temperature: 'Temp AF', elapsed: 'Timed AF',
  hfr: 'HFR AF', dither: 'Dither', drift: 'Drift correction',
};

export function actorName(actor: CommandActor) {
  if (actor.source === 'automatic') return 'Automatic';
  const name = [actor.account ?? 'Local', actor.token_label].filter(Boolean).join(' · ');
  if (actor.source === 'live') return name + ' · Live';
  return actor.source === 'mcp' ? name + ' · MCP' : name;
}

function actionName(route: string, method: string) {
  const parts = route.split('/').filter(part => part && !part.startsWith('{'));
  const section = parts.shift() ?? '';
  const name = section === 'exposures' ? 'Run' : section === 'director' ? 'Plan' : words(section);
  const verb = method === 'DELETE' ? 'Remove' : parts.length ? words(parts.join(' ')) :
    method === 'PUT' ? 'Save' : ['Run', 'Autofocus', 'Guiding', 'Centering'].includes(name) ? 'Start' : '';
  return [verb, name].filter(Boolean).join(' ');
}


/** One journal record as a line, and whether it needs attention. */
export function describe(record: JournalRecord): { text: string; attention: boolean } {
  const line = (text: string, attention = false) => ({ text, attention });
  switch (record.kind) {
    case 'started':
      return line(`Daemon started · v${record.version}`);
    case 'stopping':
      return line('Daemon stopping');
    case 'setup_changed':
      return line('Equipment updated');
    case 'safety_changed':
      return line('Safety settings updated');
    case 'source_safe':
      return line(`${record.source} · Safe`);
    case 'source_unsafe':
      return line(`${record.source} · Unsafe. ${record.reason}`, true);
    case 'safety_acted': {
      const action = {
        stopped: ['Equipment stopped', 'Stop equipment'],
        parked: ['Mount parked', 'Park mount'],
        closed: ['Roof closed', 'Close roof'],
      }[record.action];
      const why = {
        unsafe: 'Unsafe',
        asked: 'Manual',
        dawn: 'Dawn',
        drill: 'Drill',
      }[record.cause];
      const took = record.seconds === null ? '' : ` · ${Math.round(record.seconds)} s`;
      const [completed, requested] = action;
      return record.problem === null
        ? line(`${why} · ${completed}${took}`)
        : line(`${why} · ${requested}${took}. ${record.problem}`, true);
    }
    case 'safety_drilled':
      return line(`Drill · ${record.source} marked unsafe`);
    case 'recovery': {
      const { phase, actor, notes, accepted } = record.decision;
      const label = phase === 'verified' ? (accepted ? 'Equipment accepted' : 'Equipment checked')
        : phase === 'blocked' ? 'Recovery blocked' : 'Review equipment';
      return line([label, actor?.account, ...notes].filter(Boolean).join(' · '), phase !== 'verified');
    }
    case 'dome_follow':
      return line([record.dome, 'Dome follow', words(record.phase), record.problem, record.actor.account]
        .filter(Boolean).join(' · '), !!record.problem);
    case 'roof_opening':
      return line(`Open requested · ${record.roof} · ${record.actor.account ?? 'Rig console'}`);
    case 'roof_checked':
      return record.problem
        ? line(`${record.roof} · ${record.problem}`, true)
        : line(`${record.roof} open · ${Math.round(record.seconds)} s`);
    case 'roof_closing':
      return line(`Close requested · ${record.roof}`);
    case 'safety_overridden':
      return line(`${record.source} override until ${new Date(record.until_ms).toLocaleTimeString()}`, true);
    case 'safety_override_ended':
      return line(`${record.source} override ended`);
    case 'director_paired':
      return line(`Paired with PSF Guard at ${record.address}`);
    case 'director_unpaired':
      return line('PSF Guard unpaired');
    case 'nightly':
      return line(['Nightly', record.detail, record.next_start_ms ? new Date(record.next_start_ms).toLocaleString() : ''].filter(Boolean).join(' · '));
    case 'plan_started':
      return line('Plan started');
    case 'plan_paused':
      return line(record.reason ? `Plan paused · ${record.reason}` : 'Plan paused');
    case 'plan_resumed':
      return line('Plan resumed');
    case 'device_reserved': {
      const r = record.reservation;
      return line([`Reserved until ${new Date(r.until_ms).toLocaleTimeString()}`, actorName(r.actor),
        !r.ready && 'Waiting', r.reason].filter(Boolean).join(' · '));
    }
    case 'device_ready':
      return line('Ready for manual work');
    case 'device_released':
      return line('Released · ' + (record.expired ? 'Timer' : actorName(record.actor)));
    case 'policy_paused': {
      const h = record.hold;
      return line([`${ruleNames[h.policy]} paused until ${new Date(h.until_ms).toLocaleTimeString()}`,
        record.run.camera, actorName(h.actor), h.reason].filter(Boolean).join(' · '));
    }
    case 'policy_resumed':
      return line(`${ruleNames[record.policy]} resumed · ${record.run.camera} · ${record.expired ? 'Timer' : actorName(record.actor)}`);
    case 'plan_action':
      return line(`${words(record.action)} · ${record.detail}`);
    case 'plan_ended':
      return line(`Plan ended · ${record.taken} ${record.taken === 1 ? 'frame' : 'frames'}. ${record.reason}`);
    case 'plan_frame':
      return line(`Plan frame · ${record.target} · ${record.file}`);
    case 'frame_uploaded':
      return line(`Guard upload · #${record.issued} · ${record.file}`);
    case 'upload_retention':
      return line(`Local copies · ${record.keep_days ? record.keep_days + ' days' : 'Keep all'}`);
    case 'local_copy':
      return line(`Local copy · #${record.issued} · ${record.action}`, record.action === 'missing');
    case 'upload_refused':
      return line(`PSF Guard rejected ${record.file}. ${record.reason}`, true);
    case 'mount_limit':
      return line(`Mount limit · ${record.reason}`, true);
    case 'watchdog_stopped': {
      const what = record.motion === 'slew' ? 'slew' : 'motion';
      return line(
        record.problem === null
          ? `Daemon offline. Watchdog stopped mount ${what}`
          : `Daemon offline. Watchdog failed to stop mount ${what}: ${record.problem}`,
        true,
      );
    }
    case 'watchdog_closed':
      return line(
        record.problem === null
          ? 'Daemon offline. Watchdog parked mount and closed roof'
          : `Daemon offline. Watchdog failed to close roof. ${record.problem}`,
        true,
      );
    case 'device_added':
      return line(`Added ${record.name}`);
    case 'manual_action':
      return line(actorName(record.actor) + ' · ' + actionName(record.route, record.method));
    case 'command_issued':
      return line((record.actor ? actorName(record.actor) : 'Sent') + ' · ' + commandText(record.command));
    case 'step_measured':
      return line(record.measurements.readings.map(r => stepNames[r.step] + ' ' + measured(r)).join(' · '));
    case 'command_finished': {
      const { outcome, issued } = record;
      return outcome.result === 'done'
        ? line(`Done (#${issued})`)
        : line(`${words(outcome.result)} (#${issued}): ${outcome.reason}`, outcome.result !== 'aborted');
    }
    case 'guide_evidence':
      return line(`Guide frame · ${record.reason}`, true);
    case 'frame_interrupted':
      return line(`Save interrupted (#${record.issued}) · ${record.reason}`, true);
    case 'frame_saved': {
      const flags = [record.frame?.mount_moved && 'Mount moved', record.frame?.guide_lost && 'Guide lost'].filter(Boolean);
      return line([`Saved ${record.file} (#${record.issued})`, ...flags].join(' · '), flags.length > 0);
    }
    case 'pointing_drift':
      return line(`#${record.issued} · Drift ${angle(record.off_arcsec)} · Recenter`, true);
    case 'connection_changed': {
      const { connection } = record;
      return 'reason' in connection
        ? line(`${words(connection.state)}: ${connection.reason}`, true)
        : line(words(connection.state));
    }
    case 'mount_watch':
      return record.watch.status === 'check'
        ? line(positionIssue[record.watch.reason] + ' · Verify position', true)
        : line(record.watch.status === 'open' ? 'Mount supervised' : 'Mount released');
    case 'home_checked': {
      const home = record.check;
      if (!home) return line('Position confirmed');
      if (home.reason) return line(home.reason, true);
      if (!home.finished_at_ms || !home.position) return line('Finding home');
      return line(`Home · ${words(home.position)} · ${duration((home.finished_at_ms - home.started_at_ms) / 1000)}`);
    }
    case 'position_state_changed': {
      const state = record.position_state;
      return state === 'unknown'
        ? line('Mount position lost', true)
        : line(`Mount position ${state}`);
    }
    case 'cloud_changed':
      if (!record.hold) return line(record.remaining_ms ? 'Cloud cleared' : 'Cloud budget spent');
      return line('Cloud hold · ' + (record.hold.blocked || record.hold.reason) + ' · ' +
        (record.hold.trial ? 'Testing' : 'Retry ' + new Date(record.hold.retry_at_ms).toLocaleTimeString()));
    case 'flat_trial':
      return line(`Test flat · ${record.filter ?? record.camera} · ${record.seconds} s · ${record.reading.median_adu} ADU · ${record.reading.clipped_percent.toFixed(2)}% clipped`);
    case 'filter_offsets_set':
      return line(record.profiles.length
        ? `Filter offsets · ${record.profiles.map((p) => p.request.camera + (p.enabled ? ' on' : ' off')).join(' · ')}`
        : 'Filter offsets cleared');
    case 'focus_shifted':
      return line(`${record.camera} · ${record.filter} · Offset ${record.steps} · Position ${record.position}`);
    case 'autofocus_started': {
      const { focuser, position, reason } = record;
      const trigger = reason ? ` · ${focusReason(reason)}` : '';
      if (record.backlash) return line(`Backlash test · ${focuser} at ${position} · ${record.backlash.pairs} pairs`);
      return line(`Autofocus started · ${focuser} at ${position}${trigger}`);
    }
    case 'autofocus_triggers_set': {
      const on = record.triggers.map((t) => [t.request.camera, triggerList(t)]).filter(([, list]) => list);
      return line(
        on.length
          ? `Refocus triggers · ${on.map(([camera, list]) => `${camera} (${list})`).join(' · ')}`
          : 'Refocus triggers off',
      );
    }
    case 'focus_files': {
      const c = record.change;
      const label = c.pending ? 'Cleanup started' : c.problem ?? (c.protected ? 'Protected' :
        c.removed.length ? `${c.removed.length} frames removed` : 'Unprotected');
      return line(`Focus #${c.run} · ${label}`, !!c.problem);
    }
    case 'focus_adjusted':
      return line(`${record.initial ? 'Focus reference' : 'Temp move'} · ${record.camera} · ${record.temperature_c.toFixed(1)} °C · ${record.steps > 0 ? '+' : ''}${record.steps} → ${record.position}`);
    case 'autofocus_skipped':
      return line(
        `Autofocus skipped · ${record.camera} · ${focusReason(record.reason)} · ${record.problem}`,
        true,
      );
    case 'autofocus_finished': {
      const { stage, points } = record.run;
      const { text, tone } = focusStage(stage);
      const test = record.run.backlash;
      if (test) {
        const value = test.estimate;
        const shift = value ? ` · ${value.steps.toFixed(1)} ± ${value.uncertainty.toFixed(1)} steps` : '';
        return line(`Backlash · ${text}${shift}`, tone === 'error' || !!test.warning);
      }
      return line(`Autofocus: ${text} (${points.length} points)`, tone === 'error');
    }
    case 'pointing_survey': {
      const { stage, stats } = record.survey;
      const text = stage.stage === 'failed' ? stage.reason : surveyStatus(record.survey).now;
      const result = stats ? ` · ${stats.used} solved · ${angle(stats.rms_arcsec)} RMS` : '';
      return line(`Survey · ${text}${result}`, stage.stage === 'failed');
    }
    case 'polar_alignment': {
      const { stage, before, current } = record.polar;
      const result = stage.stage === 'failed' ? stage.reason : words(stage.stage);
      const change = before && current ? ` · ${angle(before.error_arcmin * 60)} → ${angle(current.error_arcmin * 60)}` : '';
      return line(`Polar align · ${result}${change}`, stage.stage === 'failed');
    }
    case 'centering_started': {
      const { name, ra_hours, dec_degrees } = record.request.on;
      return line(`Centring on ${name ? `${name}, ` : ''}${hms(ra_hours)}, ${dms(dec_degrees)}`);
    }
    case 'centering_finished': {
      const { stage, looks } = record.centering;
      const { text, tone } = centeringStage(stage);
      const frames = `${looks.length} ${looks.length === 1 ? 'frame' : 'frames'}`;
      return line(`Centring: ${text} (${frames})`, tone === 'error');
    }
    case 'flip_rehearsal': {
      const { stage, reason, acknowledged } = record.report;
      return line(`Flip check · ${acknowledged ? 'Reviewed' : stage}${reason ? ' · ' + reason : ''}`, !!reason && !acknowledged);
    }
    case 'camera_turned':
      return line('Rotation · Recalibrate guiding');
    case 'meridian_flipped':
      return line(`${record.mount} flipped · Pier ${record.pier_side}`);
    case 'guiding_started':
      return line(`Guiding started · ${record.request.settings.camera}`);
    case 'guiding_calibrated': {
      const { ra_rate, dec_rate, problem } = record.calibration;
      const dec = dec_rate === null ? '' : `, Dec ${dec_rate.toFixed(2)} px/s`;
      const poor = problem ? `. Check calibration. ${problem}` : '';
      return line(`Guiding calibrated, RA ${ra_rate.toFixed(2)} px/s${dec}${poor}`, problem !== null);
    }
    case 'mount_dithered': {
      const { east_ms, north_ms, settle_ms } = record;
      const moves = [east_ms && `${east_ms > 0 ? 'E' : 'W'} ${Math.abs(east_ms)} ms`,
        north_ms && `${north_ms > 0 ? 'N' : 'S'} ${Math.abs(north_ms)} ms`].filter(Boolean);
      return line(`Mount dither · ${moves.join(' · ')} · ${(settle_ms / 1000).toFixed(1)} s settle`);
    }
    case 'guiding_dithered': {
      const { pixels, settled_seconds: settled } = record;
      const how = settled === null ? 'settling timed out' : `settled in ${settled.toFixed(0)} s`;
      return line(`Dithered ${pixels.toFixed(1)} px, ${how}`, settled === null);
    }
    case 'guiding_finished': {
      const { stage, rms, request, assistant } = record.guiding;
      if (assistant) {
        const data = assistant.drift;
        const summary = data ? ` · RA ${data.ra_per_min.toFixed(2)} · Dec ${data.dec_per_min.toFixed(2)} px/min` : '';
        const result = assistant.result;
        const backlash = result ? ` · ${result.problem ?? `Backlash ${result.milliseconds} ms`}` : '';
        const state = assistant.complete ? 'Guide test' : stage.stage === 'ended' ? 'Test cancelled' : guideStage(stage).text;
        return line(state + summary + backlash, stage.stage === 'failed');
      }
      const { text, tone } = guideStage(stage);
      const error = rms ? ` (RMS error ${guideDistance(rms.total, request.settings.scale_arcsec)})` : '';
      return line(`${text}${error}`, tone === 'error');
    }
    case 'routines_changed':
      return line(`Routines saved · ${record.book.routines.length} · ${actorName(record.actor)}`);
    case 'routine_progress': {
      const { name, results, steps, stage, acknowledged_by, actor } = record.run;
      const status = acknowledged_by ? 'Reviewed' : words(stage.stage);
      const why = 'reason' in stage ? ` · ${stage.reason}` : '';
      return line(`Routine · ${name} · ${status} · ${results.length}/${steps.length} · ${actorName(acknowledged_by ?? actor)}${why}`,
        !acknowledged_by && (stage.stage === 'failed' || stage.stage === 'interrupted'));
    }
    case 'sequence_changed':
      return line(`${record.name} · ${record.request ? 'Sequence saved' : 'Sequence deleted'}`);
    case 'automation':
      return line(record.hold ? `Equipment hold · ${record.hold.interrupt ? 'Stop frames' : 'Finish frames'}` : 'Hold released');
    case 'exposure_run': {
      const { run } = record;
      const left = runLeft(run).frames;
      const { text, tone } = runStage(run.stage);
      const count = `${runTaken(run)} of ${runTaken(run) + left} frames`;
      const queued = (run.action_next ? ` · ${words(run.action_next)} queued` : '') + (run.focus_next ? ' · AF queued' : '');
      return line(`${run.request.camera} · ${count} · ${text}${queued}`, tone === 'warning');
    }
  }
}
