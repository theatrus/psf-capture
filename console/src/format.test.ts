import { describe as group, expect, it } from 'vitest';
import { angle, describe, dms, hms } from './format';

group('format', () => {
  it('writes angles as an observer reads them', () => {
    expect(hms(5.5881)).toBe('5h 35m 17s');
    expect(hms(23.99999)).toBe('0h 00m 00s');
    expect(hms(-1)).toBe('23h 00m 00s');
    expect(dms(-5.3911)).toBe('−5° 23′ 28″');
    expect(dms(-0.5)).toBe('−0° 30′ 00″');
    expect(dms(-0.00001)).toBe('+0° 00′ 00″');
  });

  it('writes journal records as lines', () => {
    expect(
      describe({ kind: 'command_issued', command: { command: 'slew', ra_hours: 5, dec_degrees: -5 } }).text,
    ).toBe('Sent: slew, ra hours 5, dec degrees -5');
    const dark = { command: 'expose', seconds: 300, image_type: 'dark', save: true } as const;
    expect(describe({ kind: 'command_issued', command: dark }).text).toBe('Sent: expose, seconds 300, dark');
    expect(describe({ kind: 'command_issued', command: { ...dark, save: false } }).text).toBe(
      'Sent: expose, seconds 300, dark, not saved',
    );
    expect(describe({ kind: 'command_issued', command: { command: 'park' } }).text).toBe('Sent: park');
    expect(
      describe({ kind: 'command_finished', issued: 7, outcome: { result: 'uncertain', reason: 'no answer' } }),
    ).toEqual({ text: 'Uncertain (#7): no answer', attention: true });
  });

  it('says when autofocus starts by itself, and why it did or could not', () => {
    const request = { camera: 'main', seconds: 2, step: 100, side: 4, save: true };
    const off = { request, filter: false, degrees: null, minutes: null, hfr_percent: null };
    const set = (triggers: (typeof off)[]) => describe({ kind: 'autofocus_triggers_set', triggers }).text;
    expect(set([off])).toBe('Autofocus set to start only when asked');
    expect(
      describe({ kind: 'autofocus_triggers_set', triggers: [{ ...off, filter: true, degrees: 1.5, hfr_percent: 15 }] })
        .text,
    ).toBe('Autofocus set to start by itself, for main: a new filter, 1.5 °C, stars 15% larger');
    const started = { kind: 'autofocus_started', request, focuser: 'focuser', position: 5000 } as const;
    expect(describe({ ...started, reason: null }).text).toBe('Autofocus started, with focuser at 5000');
    expect(describe({ ...started, reason: { reason: 'temperature', from: 12, to: 9.84 } }).text).toBe(
      'Autofocus started by itself, as the focuser went from 12.0 to 9.8 °C, with focuser at 5000',
    );
    const skipped = { kind: 'autofocus_skipped', camera: 'main', problem: 'The focuser is not connected' } as const;
    expect(describe({ ...skipped, reason: { reason: 'time', minutes: 61 } })).toEqual({
      text: 'Autofocus was due for main, as the last run ended 61 minutes before, but could not start: The focuser is not connected',
      attention: true,
    });
  });
});

group('angle', () => {
  it('picks a unit, and never rounds up to a whole next one', () => {
    expect([0, 12.4, 59.4, 59.6, 3596, 3598, 14_299].map(angle)).toEqual([
      '0″',
      '12″',
      '59″',
      '1.0′',
      '59.9′',
      '1.00°',
      '3.97°',
    ]);
  });
});
