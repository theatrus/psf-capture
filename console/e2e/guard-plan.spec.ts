import { expect, test } from '@playwright/test';

// Only registered inside tools/check_guard_plan.py --browsers. That fixture
// pauses a fresh simulated rig after three exposures. Never resume it here.
const url = process.env.PSF_TEST_PLAN_URL;
if (url && /^http:\/\/127\.0\.0\.1:\d+$/.test(url)) {
  const recovery = process.env.PSF_TEST_PLAN_RECOVERY === '1';
  test(recovery ? 'keep Guard paused after restart review' : 'intervene in the paused Guard plan', async ({ page, request }) => {
    const api = url + '/api/v1';
    const devices = (await (await request.get(api + '/report')).json()).data.devices;
    expect(devices.map((d: { backend: string }) => d.backend)).toEqual(Array(5).fill('simulator'));
    const run = async () => (await (await request.get(api + '/director')).json()).data.run;
    const before = await run();
    expect(before).toMatchObject({
      started_at_ms: Number(process.env.PSF_TEST_PLAN_STARTED),
      stage: { stage: 'paused' },
      taken: 3,
    });
    await page.goto(url);
    const button = (name: string) => page.getByRole('button', { name, exact: true });
    await button('Frame history').click();
    const history = page.getByRole('dialog', { name: 'Frame history' });
    await expect(history.getByText('Guard · Uploaded', { exact: false })).toHaveCount(3);
    await history.getByRole('button', { name: 'Close history' }).click();
    if (recovery) {
      expect(before.action_next).toEqual({ action: 'recenter' });
      const restart = page.getByRole('region', { name: 'Restart' });
      const report = (await (await request.get(api + '/recovery')).json()).data;
      expect(report.plan).toMatchObject({
        started_at_ms: before.started_at_ms,
        saved: 3,
        work: { action: 'recenter' },
      });
      if (report.phase === 'review') {
        await expect(button('Resume')).toBeDisabled();
        await restart.getByRole('button', { name: 'Review', exact: true }).click();
        await expect(restart).toContainText('Recovered plan');
        await expect(restart).toContainText('Queued · Recenter');
        await restart.getByRole('button', { name: 'Use current' }).click();
      }
      await expect(restart).toContainText('Equipment accepted');
      await expect(button('Resume')).toBeEnabled();
      await expect(button('Remove recenter')).toBeEnabled();
      expect(await run()).toEqual(before);
      return;
    }
    expect(before.action_next).toBeUndefined();
    await expect(button('Resume')).toBeEnabled();
    await expect(button('Focus next')).toBeEnabled();
    await expect(button('Skip target')).toHaveAttribute('title', `Skip ${before.target.name} once`);
    const rules = page.getByRole('region', { name: 'Run rules' });
    await rules.getByText('Pause rules', { exact: true }).click();
    await rules.getByRole('combobox', { name: 'Rule', exact: true }).selectOption('drift');
    await rules.getByLabel('Reason').fill('Testing the mount');
    await button('Pause rule').click();
    await expect(rules).toContainText('Testing the mount');
    expect((await run()).policy_holds[0].policy).toBe('drift');
    await button('Skip target').click();
    await expect(button('Cancel skip')).toBeEnabled();
    expect((await run()).action_next).toEqual({ action: 'skip_target', target_id: before.target.id });
    await page.reload();
    await expect(button('Cancel skip')).toBeEnabled();
    await expect(button('Resume Drift correction')).toBeEnabled();
    await button('Resume Drift correction').click();
    await expect(rules).not.toContainText('Testing the mount');
    await button('Cancel skip').click();
    await button('Recenter').click();
    await expect(button('Remove recenter')).toBeEnabled();
    await expect(page.locator('.run-next strong')).toContainText('Recenter');
    expect(await page.evaluate(() => document.documentElement.scrollWidth - innerWidth)).toBeLessThanOrEqual(1);
    await button('Remove recenter').click();
    await expect(button('Recenter')).toBeEnabled();
    expect(await run()).toEqual(before);
    await page.getByRole('link', { name: 'Setup', exact: true }).click();
    await page.getByRole('link', { name: 'Plan', exact: true }).click();
    const goals = page.getByRole('region', { name: 'The plan' });
    await expect(goals).toContainText('2×2 · Mode 1 · Gain 127 · Offset 21');
    await goals.scrollIntoViewIfNeeded();
    expect(await page.evaluate(() => document.documentElement.scrollWidth - innerWidth)).toBeLessThanOrEqual(1);
    const nights = page.getByRole('region', { name: 'Nightly starts' });
    const state = async () => (await (await request.get(api + '/director')).json()).data;
    const speed = page.getByRole('form', { name: 'Upload speed' });
    const input = speed.getByRole('spinbutton', { name: 'Upload limit' });
    await expect(speed).toContainText('KiB/s');
    await input.fill('512');
    await button('Set limit').click();
    await expect.poll(async () => (await state()).uploads.limit_kib_s).toBe(512);
    await expect(button('No limit')).toBeEnabled();
    expect(await speed.evaluate(el => el.scrollWidth - el.clientWidth)).toBeLessThanOrEqual(1);
    if ((page.viewportSize()?.width ?? 900) < 500) {
      const [set, clear] = await Promise.all([button('Set limit').boundingBox(), button('No limit').boundingBox()]);
      expect(Math.abs(set!.width - clear!.width)).toBeLessThanOrEqual(1);
      expect(Math.abs(set!.y - clear!.y)).toBeLessThanOrEqual(1);
    }
    await button('No limit').click();
    await expect.poll(async () => (await state()).uploads.limit_kib_s).toBeUndefined();
    await expect(input).toHaveValue('');
    expect(await run()).toEqual(before);
    expect((await state()).nightly).toBeUndefined();
    try {
      await button('Schedule').click();
      await expect(nights).toContainText('move unattended');
      await button('Enable nightly').click();
      await expect(nights).toContainText('Next start');
      const future = (await (await request.get(api + '/director')).json()).data.nightly;
      expect(future.next_start_ms).toBeGreaterThan(Date.now());
      await page.getByRole('link', { name: 'Run', exact: true }).click();
      await expect(page.getByRole('complementary', { name: 'Run tools' })).toBeVisible();
      await nights.scrollIntoViewIfNeeded();
      await expect(nights).toContainText('Next start');
      await expect(button('Resume')).toBeEnabled();
      const [suspend, cancel] = await Promise.all([button('Suspend').boundingBox(), button('Cancel schedule').boundingBox()]);
      expect(Math.abs(suspend!.width - cancel!.width)).toBeLessThanOrEqual(1);
      expect(Math.abs(suspend!.y - cancel!.y)).toBeLessThanOrEqual(1);
      await button('Suspend').click();
      await expect(nights).toContainText('Suspended');
      await page.reload();
      await button('Resume nightly').click();
      await button('Enable nightly').click();
      await expect(nights).toContainText('Next start');
      await button('Cancel schedule').click();
      await expect(button('Remove schedule')).toBeEnabled();
      expect(await page.evaluate(() => document.documentElement.scrollWidth - innerWidth)).toBeLessThanOrEqual(1);
      await button('Remove schedule').click();
      await expect(nights).toHaveCount(0);
    } finally {
      const held = await state();
      if (held.nightly && held.run?.started_at_ms === before.started_at_ms) {
        await request.post(api + '/director/nightly', { data: { action: 'cancel', id: held.nightly.id } });
      }
    }
    expect(await run()).toEqual(before);
  });
}
