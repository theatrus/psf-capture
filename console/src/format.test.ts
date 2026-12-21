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
