import type { DeviceCommand, JournalRecord } from './api/types';

const two = (n: number) => String(n).padStart(2, '0');

/** Hours of right ascension, as `5h 35m 17s`. */
export function hms(hours: number): string {
  const t = Math.round((((hours % 24) + 24) % 24) * 3600) % 86_400;
  return `${Math.floor(t / 3600)}h ${two(Math.floor(t / 60) % 60)}m ${two(t % 60)}s`;
}

/** Degrees of declination, as `−5° 23′ 28″`. */
export function dms(degrees: number): string {
  const t = Math.round(Math.abs(degrees) * 3600);
  const sign = degrees < 0 && t > 0 ? '−' : '+';
  return `${sign}${Math.floor(t / 3600)}° ${two(Math.floor(t / 60) % 60)}′ ${two(t % 60)}″`;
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
  const { command, ...values } = sent;
  const list = Object.entries(values).map(([key, value]) => `${key.replaceAll('_', ' ')} ${value}`);
  return [words(command).toLowerCase(), ...list].join(', ');
}

/** One journal record as a line, and whether it needs attention. */
export function describe(record: JournalRecord): { text: string; attention: boolean } {
  const line = (text: string, attention = false) => ({ text, attention });
  switch (record.kind) {
    case 'started':
      return line(`Daemon started, version ${record.version}`);
    case 'stopping':
      return line('Daemon stopping');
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
  }
}
