import { expect, test } from '@playwright/test';

// Only registered inside tools/check_guard_plan.py --browsers. That fixture
// pauses a fresh simulated rig after three exposures. Never resume it here.
const url = process.env.PSF_TEST_PLAN_URL;
if (url && /^http:\/\/127\.0\.0\.1:\d+$/.test(url)) {
  test('intervene in the paused Guard plan', async ({ page, request }) => {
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
    expect(before.action_next).toBeUndefined();
    await page.goto(url);
    const button = (name: string) => page.getByRole('button', { name, exact: true });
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
  });
}
