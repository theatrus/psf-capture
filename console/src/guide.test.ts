import { describe, expect, it } from 'vitest';
import type { DeviceSummary, GuideSettings } from './api/types';
import { guideDraft, guidedBy, runGuideDraft, runGuidingOf, settingsOf } from './guide';

describe('Predictive PEC', () => {
  const cameras = [{ id: 'guider' }] as DeviceSummary[];
  const base = settingsOf(guideDraft(cameras))!;
  const auto: GuideSettings = { ...base, predictive_pec: {} };
  const fixed: GuideSettings = { ...base, predictive_pec: { worm_seconds: 479.4 } };

  it.each([base, auto, fixed])('restores a guide and a saved run', settings => {
    expect(settingsOf(guideDraft(cameras, settings))).toEqual(settings);
    const run = { settings, dither: null };
    expect(runGuidingOf(runGuideDraft(cameras, run))?.settings).toEqual(settings);
  });

  it('clears the old period on a camera change and omits PEC on hysteresis', () => {
    const draft = guideDraft(cameras, fixed);
    expect(settingsOf({ ...draft, ra: 'hysteresis' })).toEqual(base);
    const next = guidedBy(draft, { id: 'other' } as DeviceSummary);
    expect(settingsOf(next)?.predictive_pec).toEqual({});
  });

  it.each(['0', '4', '-3', '86401', 'NaN'])('rejects %s seconds with 2 s exposures', worm => {
    expect(settingsOf({ ...guideDraft(cameras, auto), worm })).toBeNull();
  });
});
