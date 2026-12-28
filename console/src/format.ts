import type {
  AutofocusReason,
  AutofocusStage,
  AutofocusTriggers,
  CenteringStage,
  DeviceCommand,
  ExposureRun,
  ExposureStage,
  ExposureStep,
  GuideStage, JournalRecord,
} from './api/types';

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

/** A command and its values, such as `expose, seconds 2`. */
export function commandText(sent: DeviceCommand): string {
  if (sent.command === 'expose') {
    const kept = sent.save ? '' : ', not saved';
    return `expose, seconds ${sent.seconds}, ${sent.image_type}${kept}`;
  }
  if (sent.command === 'cool') return `cool to ${sent.target_c} °C`;
  if (sent.command === 'set_camera') {
    const set = Object.entries({ gain: sent.gain, offset: sent.offset }).filter(([, value]) => value !== null);
    return `set ${set.map(([key, value]) => `${key} ${value}`).join(', ')}`;
  }
  const { command, ...values } = sent;
  const list = Object.entries(values).map(([key, value]) => `${key.replaceAll('_', ' ')} ${value}`);
  return [words(command).toLowerCase(), ...list].join(', ');
}

export const focusEnded = ({ stage }: AutofocusStage) => ['focused', 'failed', 'cancelled', 'stopped'].includes(stage);

/** Where an autofocus run stands, and the notice it deserves. */
export function focusStage(at: AutofocusStage): { text: string; tone?: 'good' | 'error' } {
  const left = (position: number | null) => (position === null ? '' : ` The focuser is at ${position}.`);
  switch (at.stage) {
    case 'starting':
      return { text: 'Measuring the stars where the focuser is' };
    case 'measuring':
      return { text: `Measuring the curve, at ${at.position}` };
    case 'checking':
      return { text: `Checking best focus, at ${at.position}` };
    case 'returning':
      return { text: 'Putting the focuser back where it started' };
    case 'focused':
      return { text: `In focus at ${at.position}, with stars of ${at.hfr.toFixed(2)} px`, tone: 'good' };
    case 'failed':
      return { text: `Autofocus failed. ${at.reason}.${left(at.position)}`, tone: 'error' };
    case 'cancelled':
      return { text: `Cancelled.${left(at.position)}` };
    case 'stopped':
      return { text: `Stopped before it was done, so focus may be off.${left(at.position)}`, tone: 'error' };
  }
}

/** Why a run started by itself, to follow "as". */
export function focusReason(why: AutofocusReason): string {
  switch (why.reason) {
    case 'no_run':
      return 'no finished run is known';
    case 'filter':
      return why.from === null ? `the filter is now ${why.to}` : `the filter changed from ${why.from} to ${why.to}`;
    case 'temperature':
      return `the focuser went from ${why.from.toFixed(1)} to ${why.to.toFixed(1)} °C`;
    case 'time':
      return `the last run ended ${why.minutes} minutes before`;
    case 'hfr':
      return `the stars grew from ${why.from.toFixed(2)} to ${why.to.toFixed(2)} px`;
  }
}

/** What starts a run by itself, as a list. Empty if nothing does. */
export function triggerList({ filter, degrees, minutes, hfr_percent }: AutofocusTriggers): string {
  return [
    filter && 'a new filter',
    degrees !== null && `${degrees} °C`,
    minutes !== null && `${minutes} minutes`,
    hfr_percent !== null && `stars ${hfr_percent}% larger`,
  ]
    .filter(Boolean)
    .join(', ');
}

export const centeringEnded = ({ stage }: CenteringStage) => stage !== 'slewing' && stage !== 'looking';

/** Where a centring stands, and the notice it deserves. */
export function centeringStage(at: CenteringStage): { text: string; tone?: 'good' | 'error' } {
  switch (at.stage) {
    case 'slewing':
      return { text: 'Slewing to the target' };
    case 'looking':
      return { text: 'Looking where the camera points' };
    case 'centered':
      return { text: `Centred, ${angle(at.off_arcsec)} off`, tone: 'good' };
    case 'failed':
      return { text: `Not centred. ${at.reason}.`, tone: 'error' };
    case 'cancelled':
      return { text: 'Cancelled. The mount stays where it was then.' };
    case 'stopped':
      return { text: 'Stopped before the target was centred', tone: 'error' };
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

export const runEnded = ({ stage }: ExposureStage) => stage === 'done' || stage === 'ended';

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
export const stepName = ({ filter, seconds, image_type }: ExposureStep) =>
  [filter, image_type === 'light' && filter ? null : words(image_type), `${seconds} s`].filter(Boolean).join(', ');

/** Where an exposure run stands, and the notice it deserves. */
export function runStage(at: ExposureStage): { text: string; tone?: 'good' | 'warning' } {
  switch (at.stage) {
    case 'running':
      return { text: 'Taking frames' };
    case 'pausing':
      return { text: 'Pausing after this frame' };
    case 'ending':
      return { text: 'Ending after this frame' };
    case 'retrying': {
      const when = new Date(at.at_ms).toLocaleTimeString();
      return { text: `A frame failed, and is tried again at ${when}. ${at.reason}`, tone: 'warning' };
    }
    case 'awaiting_flip':
      return { text: `Waiting to flip the mount at ${new Date(at.at_ms).toLocaleTimeString()}` };
    case 'paused':
      return at.reason === null ? { text: 'Paused' } : { text: `Paused. ${at.reason}`, tone: 'warning' };
    case 'done':
      return { text: 'Every frame is taken', tone: 'good' };
    case 'ended':
      return { text: 'Ended early' };
  }
}

export const guideEnded = ({ stage }: GuideStage) => ['ended', 'stopped', 'failed'].includes(stage);

/** Where guiding stands, and the notice it deserves. */
export function guideStage(at: GuideStage): { text: string; tone?: 'good' | 'warning' | 'error' } {
  switch (at.stage) {
    case 'starting':
      return { text: 'Looking for a guide star' };
    case 'calibrating':
      return { text: `Calibrating, moving ${at.direction}${at.step > 0 ? `, step ${at.step}` : ''}` };
    case 'settling':
      return { text: 'Guiding, and settling' };
    case 'guiding':
      return { text: 'Guiding', tone: 'good' };
    case 'star_lost':
      return { text: 'The guide star is lost. Looking for it', tone: 'warning' };
    case 'ended':
      return { text: 'Guiding was ended' };
    case 'stopped':
      return { text: 'Someone stopped the equipment, which ended the guiding' };
    case 'failed':
      return { text: `Guiding failed. ${at.reason}.`, tone: 'error' };
  }
}

/** A distance on the guide camera: in arcseconds if its scale is known. */
export const guideDistance = (pixels: number, scale: number | null): string =>
  `${(pixels * (scale ?? 1)).toFixed(2)}${scale ? '″' : ' px'}`.replace('-', '−');

/** One journal record as a line, and whether it needs attention. */
export function describe(record: JournalRecord): { text: string; attention: boolean } {
  const line = (text: string, attention = false) => ({ text, attention });
  switch (record.kind) {
    case 'started':
      return line(`Daemon started, version ${record.version}`);
    case 'stopping':
      return line('Daemon stopping');
    case 'setup_changed':
      return line('The equipment was changed');
    case 'safety_changed':
      return line('What watches the weather and the roof was changed');
    case 'source_safe':
      return line(`${record.source} says it is safe`);
    case 'source_unsafe':
      return line(`${record.source} is not safe. ${record.reason}`, true);
    case 'safety_acted': {
      const did = {
        stopped: 'The equipment was stopped',
        parked: 'The mount was parked',
        closed: 'The roof is closed',
      }[record.action];
      const why = {
        unsafe: 'as it was not safe',
        asked: 'as someone asked for it',
        dawn: 'as the night was over',
        drill: 'for a drill',
      }[record.cause];
      const took = record.seconds === null ? '' : `, after ${Math.round(record.seconds)} s`;
      const what = `${did}, ${why}${took}`;
      return line(record.problem === null ? what : `${what}. ${record.problem}`, record.problem !== null);
    }
    case 'safety_drilled':
      return line(`A drill: ${record.source} counts as not safe`);
    case 'roof_closing':
      return line(`${record.roof} is told to close`);
    case 'safety_overridden':
      return line(`Someone answers for ${record.source} until ${new Date(record.until_ms).toLocaleTimeString()}`, true);
    case 'safety_override_ended':
      return line(`${record.source} counts again`);
    case 'director_paired':
      return line(`Paired with PSF Guard at ${record.address}`);
    case 'director_unpaired':
      return line('No longer paired with PSF Guard');
    case 'plan_started':
      return line('Started to carry the plan out');
    case 'plan_resumed':
      return line('The daemon is back, and goes on with the plan');
    case 'plan_ended':
      return line(`The plan ended after ${record.taken} ${record.taken === 1 ? 'frame' : 'frames'}. ${record.reason}`);
    case 'plan_frame':
      return line(`A frame of ${record.target} for the plan: ${record.file}`);
    case 'upload_refused':
      return line(`PSF Guard does not want ${record.file}. ${record.reason}`, true);
    case 'watchdog_stopped': {
      const what = record.motion === 'slew' ? 'slew' : 'motion';
      return line(
        record.problem === null
          ? `The daemon was gone, so its watchdog stopped the mount’s ${what}`
          : `The daemon was gone, and its watchdog could not stop the mount’s ${what}: ${record.problem}`,
        true,
      );
    }
    case 'watchdog_closed':
      return line(
        record.problem === null
          ? 'The daemon was gone, so its watchdog parked the mount and closed the roof'
          : `The daemon was gone, and its watchdog could not close the roof: ${record.problem}`,
        true,
      );
    case 'device_added':
      return line(`Added ${record.name}`);
    case 'command_issued':
      return line(`Sent: ${commandText(record.command)}`);
    case 'command_finished': {
      const { outcome, issued } = record;
      return outcome.result === 'done'
        ? line(`Done (#${issued})`)
        : line(`${words(outcome.result)} (#${issued}): ${outcome.reason}`, outcome.result !== 'aborted');
    }
    case 'frame_saved':
      return line(`Saved ${record.file} (#${record.issued})`);
    case 'connection_changed': {
      const { connection } = record;
      return 'reason' in connection
        ? line(`${words(connection.state)}: ${connection.reason}`, true)
        : line(words(connection.state));
    }
    case 'position_state_changed': {
      const state = record.position_state;
      return state === 'unknown'
        ? line('The mount has lost its position', true)
        : line(`The mount’s position is ${state === 'known' ? 'known' : 'assumed to be right'}`);
    }
    case 'autofocus_started': {
      const { focuser, position, reason } = record;
      const how = reason ? `started by itself, as ${focusReason(reason)}` : 'started';
      return line(`Autofocus ${how}, with ${focuser} at ${position}`);
    }
    case 'autofocus_triggers_set': {
      const on = record.triggers.map((t) => [t.request.camera, triggerList(t)]).filter(([, list]) => list);
      return line(
        on.length
          ? `Autofocus set to start by itself, ${on.map(([camera, list]) => `for ${camera}: ${list}`).join('; ')}`
          : 'Autofocus set to start only when asked',
      );
    }
    case 'autofocus_skipped':
      return line(
        `Autofocus was due for ${record.camera}, as ${focusReason(record.reason)}, but could not start: ${record.problem}`,
        true,
      );
    case 'autofocus_finished': {
      const { stage, points } = record.run;
      const { text, tone } = focusStage(stage);
      return line(`Autofocus: ${text} (${points.length} points)`, tone === 'error');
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
    case 'meridian_flipped':
      return line(`${record.mount} flipped to the ${record.pier_side} side of its pier`);
    case 'guiding_started':
      return line(`Guiding started with ${record.request.settings.camera}`);
    case 'guiding_calibrated': {
      const { ra_rate, dec_rate, problem } = record.calibration;
      const dec = dec_rate === null ? '' : `, Dec ${dec_rate.toFixed(2)} px/s`;
      const poor = problem ? `. It may be poor: ${problem}` : '';
      return line(`Guiding calibrated, RA ${ra_rate.toFixed(2)} px/s${dec}${poor}`, problem !== null);
    }
    case 'guiding_dithered': {
      const { pixels, settled_seconds: settled } = record;
      const how = settled === null ? 'and did not settle in time' : `and settled in ${settled.toFixed(0)} s`;
      return line(`Dithered by ${pixels.toFixed(1)} px, ${how}`, settled === null);
    }
    case 'guiding_finished': {
      const { stage, rms, request } = record.guiding;
      const { text, tone } = guideStage(stage);
      const error = rms ? ` (RMS error ${guideDistance(rms.total, request.settings.scale_arcsec)})` : '';
      return line(`${text}${error}`, tone === 'error');
    }
    case 'exposure_run': {
      const { run } = record;
      const left = runLeft(run).frames;
      const { text, tone } = runStage(run.stage);
      const count = `${runTaken(run)} of ${runTaken(run) + left} frames`;
      return line(`Run on ${run.request.camera}, ${count}: ${text}`, tone === 'warning');
    }
  }
}
