import { describe as group, expect, it } from 'vitest';
import type { ExposureRun } from './api/types';
import { angle, describe, dms, duration, exposureTime, hms, meridianAt, nextStep, parseDeclination, parseRightAscension, stepName } from './format';

group('format', () => {
  it('keeps short exposures legible without losing bias readings', () => {
    expect(exposureTime(0.2057278)).toBe('0.206 s');
    expect(exposureTime(0.00003)).toBe('30 µs');
    expect(exposureTime(0)).toBe('0 s');
    expect(exposureTime(120)).toBe('120 s');
  });
  it('writes angles as an observer reads them', () => {
    expect(hms(5.5881)).toBe('5h 35m 17s');
    expect(hms(23.99999)).toBe('0h 00m 00s');
    expect(hms(-1)).toBe('23h 00m 00s');
    expect(hms(5.5881, 1)).toBe('5h 35m 17.2s');
    expect(hms(1.9999999, 1)).toBe('2h 00m 00.0s');
    expect(hms(1.0013, 1)).toBe('1h 00m 04.7s');
    expect(dms(-5.3911)).toBe('−5° 23′ 28″');
    expect(dms(-0.5)).toBe('−0° 30′ 00″');
    expect(dms(-0.00001)).toBe('+0° 00′ 00″');
  });

  it('knows when something is on the meridian', () => {
    const zero = 1_700_000_000_000;
    const hour = 86_164_090.5 / 24;
    // the crossing nearest to now, whether it is over or not
    expect(meridianAt(2, zero, zero)).toBeCloseTo(zero + 2 * hour);
    expect(meridianAt(22, zero, zero)).toBeCloseTo(zero - 2 * hour);
    expect(meridianAt(2, zero, zero + 49 * hour)).toBeCloseTo(zero + 50 * hour);
  });

  it('reads coordinates in the forms people type and paste', () => {
    const ra = 5 + 35 / 60 + 17.3 / 3600;
    for (const text of ['5h 35m 17.3s', '5 35 17.3', '05:35:17.3', '5h35m17.3s', ' 5H 35′ 17.3″ ', String(ra)]) {
      expect(parseRightAscension(text), text).toBeCloseTo(ra, 9);
    }
    const dec = -(5 + 23 / 60 + 28 / 3600);
    for (const text of ['-5 23 28', '−5° 23′ 28″', '–5:23:28', `-5d 23' 28"`, "-5°23'28''", '-05 23 28.0']) {
      expect(parseDeclination(text), text).toBeCloseTo(dec, 9);
    }
    // the sign holds for the minutes too
    expect(parseDeclination('-0 30')).toBe(-0.5);
    expect(parseDeclination('+41')).toBe(41);
    expect(parseDeclination('-90')).toBe(-90);
    expect(parseRightAscension('0')).toBe(0);

    const notRa = ['', '24', '-1', '83.8°', '5h 17s', '5 60', '5.5 30', '5 35 17 2', 'M 42', '5 35m 17h', '1e1'];
    for (const text of notRa) expect(parseRightAscension(text), text).toBeNull();
    for (const text of ['', '90 0 1', '-91', '5h 23m', '--5', '5 23 60']) {
      expect(parseDeclination(text), text).toBeNull();
    }
    // what the console writes, it reads
    expect(parseRightAscension(hms(ra, 1))).toBeCloseTo(ra, 6);
    expect(parseDeclination(dms(dec))).toBeCloseTo(dec, 9);
  });

  it('writes journal records as lines', () => {
    expect(
      describe({ kind: 'command_issued', command: { command: 'slew', ra_hours: 5, dec_degrees: -5 } }).text,
    ).toBe('Sent · Slew · RA 5 h · Dec -5°');
    const dark = { command: 'expose', seconds: 300, image_type: 'dark', save: true } as const;
    expect(describe({ kind: 'command_issued', command: dark }).text).toBe('Sent · Dark · 300 s');
    const actor = { source: 'mcp' as const, account: 'ada', token_label: 'planner' };
    expect(describe({ kind: 'command_issued', command: dark, actor }).text)
      .toBe('ada · planner · MCP · Dark · 300 s');
    expect(describe({ kind: 'manual_action', actor, method: 'POST', route: '/exposures/{camera}/pause' }).text)
      .toBe('ada · planner · MCP · Pause Run');
    expect(describe({ kind: 'command_issued', command: dark,
      actor: { source: 'automatic', account: null, token_label: null } }).text)
      .toBe('Automatic · Dark · 300 s');
    expect(describe({ kind: 'command_issued', command: { ...dark, save: false } }).text).toBe(
      'Sent · Dark · 300 s · Unsaved',
    );
    expect(describe({ kind: 'command_issued', command: { command: 'park' } }).text).toBe('Sent · Park');
    expect(describe({ kind: 'position_state_changed', position_state: 'unknown' })).toEqual({
      text: 'Mount position lost',
      attention: true,
    });
    expect(
      describe({ kind: 'command_finished', issued: 7, outcome: { result: 'uncertain', reason: 'no answer' } }),
    ).toEqual({ text: 'Uncertain (#7): no answer', attention: true });
  });

  it('writes how long a run takes, its steps and how far it is', () => {
    expect([0, 0.25, 45, 89, 600, 3600, 6000].map(duration)).toEqual([
      '0 s',
      '0.3 s',
      '45 s',
      '89 s',
      '10 min',
      '1 h',
      '1 h 40 min',
    ]);
    const step = { filter: null, seconds: 60, image_type: 'light', count: 2 } as const;
    expect(stepName(step)).toBe('Light, 60 s');
    expect(stepName({ ...step, filter: 'Ha' })).toBe('Ha, 60 s');
    expect(stepName({ ...step, filter: 'Ha', image_type: 'flat' })).toBe('Ha, Flat, 60 s');
    const run = (a: number, b: number): ExposureRun => ({
      request: { camera: 'main', steps: [step, { ...step, count: 1 }], rounds: 2, center_on: null, guide: null, flip: null },
      started_at_ms: 0,
      taken: [a, b],
      stage: { stage: 'paused', reason: 'The run crashed' },
    });
    const taken: [number, number][] = [
      [0, 0],
      [1, 0],
      [2, 0],
      [2, 1],
      [4, 1],
      [4, 2],
    ];
    expect(taken.map(([a, b]) => nextStep(run(a, b)))).toEqual([0, 0, 1, 0, 1, null]);
    expect(describe({ kind: 'exposure_run', run: run(2, 1) })).toEqual({
      text: 'main · 3 of 6 frames · Paused. The run crashed',
      attention: true,
    });
  });

  it('says when autofocus starts by itself, and why it did or could not', () => {
    const request = { camera: 'main', seconds: 2, step: 100, side: 4, save: true };
    const off = { request, filter: false, degrees: null, minutes: null, hfr_percent: null };
    const set = (triggers: (typeof off)[]) => describe({ kind: 'autofocus_triggers_set', triggers }).text;
    expect(set([off])).toBe('Refocus triggers off');
    expect(
      describe({ kind: 'autofocus_triggers_set', triggers: [{ ...off, filter: true, degrees: 1.5, hfr_percent: 15 }] })
        .text,
    ).toBe('Refocus triggers · main (Filter change, 1.5 °C, HFR +15%)');
    const started = { kind: 'autofocus_started', request, focuser: 'focuser', position: 5000 } as const;
    expect(describe({ ...started, reason: null }).text).toBe('Autofocus started · focuser at 5000');
    expect(describe({ ...started, reason: { reason: 'temperature', from: 12, to: 9.84 } }).text).toBe(
      'Autofocus started · focuser at 5000 · Temperature 12.0 → 9.8 °C',
    );
    const skipped = { kind: 'autofocus_skipped', camera: 'main', problem: 'The focuser is not connected' } as const;
    expect(describe({ ...skipped, reason: { reason: 'time', minutes: 61 } })).toEqual({
      text: 'Autofocus skipped · main · 61 min elapsed · The focuser is not connected',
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
