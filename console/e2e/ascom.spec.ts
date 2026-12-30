import { expect } from '@playwright/test';
import { test } from './simulator';

// Opt in only on an attended Windows desktop with the ASCOM simulators.
// Pick the exact simulator ID, even if real cameras are also installed.
if (process.platform === 'win32' && process.env.PSF_TEST_ASCOM === '1') {
  test('select the Windows ASCOM simulator, capture and read a saved light', async ({ page, request, simulator }, info) => {
    const bits = info.project.name.includes('phone') ? 32 : 64;
    await simulator.shutdown();
    await simulator.start('editable');
    await page.goto(simulator.url + '/#/setup');
    await page.getByRole('combobox', { name: 'Rig', exact: true }).selectOption('real');
    await page.getByLabel('Main camera', { exact: true }).check();
    await page.getByLabel('Main camera driver').selectOption('ascom');
    await page.getByRole('button', { name: 'Find', exact: true }).click();
    const filter = page.getByRole('searchbox', { name: 'Filter drivers' });
    const choice = page.getByRole('button', { name: new RegExp(' · ASCOM\\.Simulator\\.Camera · ' + bits + '-bit$') });
    await expect(choice).toBeVisible();
    if (await filter.isVisible()) await filter.fill('ASCOM.Simulator.Camera');
    expect(await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth)).toBeLessThanOrEqual(1);
    await choice.click();
    await expect(page.getByRole('button', { name: 'Driver setup' })).toBeEnabled();
    await page.getByRole('button', { name: 'Save & connect' }).click();
    await expect(page.getByRole('article', { name: /simulator/i })).toContainText('Connected', { timeout: 30_000 });
    await page.getByRole('link', { name: 'Run', exact: true }).click();
    await page.getByRole('button', { name: 'Test frame' }).click();
    await expect.poll(() => page.getByRole('img', { name: /^Frame / }).evaluate((img: HTMLImageElement) => img.naturalWidth)).toBeGreaterThan(0);
    const step = page.getByRole('listitem', { name: 'Step 1' });
    await step.getByLabel('Seconds').fill('0.2');
    await step.getByLabel('Frames').fill('1');
    await page.getByRole('button', { name: 'Start run' }).click();
    await expect(page.locator('.run-now strong')).toHaveText('Run complete');
    await expect(page.locator('.run-next strong')).toHaveText('1 frame');
    await page.getByRole('button', { name: 'Frame history' }).click();
    const saved = page.getByRole('dialog').getByRole('button', { name: /#/ });
    await expect(saved).toHaveCount(1);
    await saved.click();
    await expect(page.getByText(/^Saved #/)).toBeVisible();
    await page.goto(simulator.url + '/#/setup');
    await expect(page.getByRole('button', { name: 'Driver setup' })).toHaveCount(0);
    await page.getByRole('combobox', { name: 'Rig', exact: true }).selectOption('simulated');
    await page.getByRole('button', { name: 'Save & connect' }).click();
    // A stale device card can stay visible as the rig restarts. Wait
    // until the old host has closed before terminating the test daemon.
    await expect.poll(async () => {
      try {
        const res = await request.get(simulator.url + '/api/v1/devices', { timeout: 2000 });
        return (await res.json()).data.find((d: { id: string }) => d.id === 'main-camera')?.backend;
      } catch {
        return undefined;
      }
    }, { timeout: 30_000 }).toBe('simulator');
  });
}
