import { expect, it } from 'vitest';
import { limitDraft, limitProblem, limitsOf } from './limits';

it('keeps the stop date when crossing midnight or loading the template', () => {
  const limits = { stop_at_ms: new Date('2031-04-27T00:05:10').getTime(), dawn: true, min_altitude_degrees: 18.5 };
  expect(limitsOf(limitDraft(limits))).toEqual(limits);
  expect(limitsOf(limitDraft())).toBeUndefined();
  expect(limitProblem(limits, false, true)).toBe('Set site');
  expect(limitProblem(limits, true, false)).toBe('Choose target');
  expect(limitProblem(limits, true, true)).toBeUndefined();
  expect(limitProblem({ ...limits, min_altitude_degrees: -1 }, true, true)).toBe('Use 0–90°');
});
