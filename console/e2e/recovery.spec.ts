import { expect } from '@playwright/test';
import type { DeviceSummary, RecoveryReport } from '../src/api/types';
import { test } from './simulator';

test('review a hard restart, inspect the saved light and resume deliberately', async ({ simulator, page, request }) => {
  const errors: string[] = [];
  page.on('pageerror', e => errors.push(e.message));
  const api = simulator.url + '/api/v1';
  const setup = await request.post(api + '/devices/main-camera/commands', {
    data: { command: 'set_camera', gain: 144, offset: null },
  });
  expect(setup.ok()).toBeTruthy();
  const start = await request.post(api + '/exposures', {
    data: { camera: 'main-camera', steps: [
      { seconds: .25, count: 1, image_type: 'light' },
      { seconds: 12, count: 1, image_type: 'light' },
    ] },
  });
  expect(start.ok()).toBeTruthy();
  await expect.poll(async () => {
    const devices: DeviceSummary[] = (await (await request.get(api + '/devices')).json()).data;
    const current = devices.find(d => d.id === 'main-camera');
    if (current?.running?.command !== 'expose' || current.running.seconds !== 12) return false;
    const point: RecoveryReport = (await (await request.get(api + '/recovery')).json()).data;
    return !!point.checkpoint_at_ms && !!current.running_since_ms && point.checkpoint_at_ms >= current.running_since_ms;
  }).toBeTruthy();
  await simulator.stop();
  await simulator.start();
  // The strip is part of Run. A slow details chunk must never insert a
  // panel above an already clickable preview.
  let details = false;
  await page.route(/\/assets\/Recovery[^/]*\.js$/, async route => {
    details = true;
    await route.continue();
  });
  await page.goto(simulator.url + '/#/run');
  const restart = page.getByRole('region', { name: 'Restart' });
  const button = (name: string) => page.getByRole('button', { name, exact: true });
  await expect(restart).toContainText('Review equipment');
  await expect(button('Resume')).toBeDisabled();
  await expect(button('Step')).toBeDisabled();
  await expect(button('End run')).toBeEnabled();
  await restart.getByRole('link', { name: 'Last frame' }).click();
  await expect(page.getByText(/^Saved #/)).toBeVisible();
  expect(details).toBe(false);
  await button('Review').click();
  await expect(restart).toContainText('Gain 144');
  await expect(restart).toContainText('Gain 100');
  await expect(restart).toContainText('Interrupted · Exposure');
  await expect(restart).toContainText('1 saved');
  await expect(restart).toContainText('Step 2');
  await expect(restart).toContainText('Gain changed');
  await expect(restart.locator('time').first()).toHaveAttribute('datetime', /T/);
  const fits = () => page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth &&
    [...document.querySelectorAll('.recovery, .recovery-device, .recovery-strip')].every(el => el.scrollWidth <= el.clientWidth + 1));
  expect(await fits()).toBe(true);
  await button('Recheck').click();
  await expect(button('Use current')).toBeEnabled();
  await button('Use current').click();
  await expect(restart).toContainText('Equipment accepted');
  await expect(button('Resume')).toBeEnabled();
  await expect(button('Step')).toBeEnabled();
  await expect(page.getByText(/^Saved #/)).toBeVisible();
  expect(await fits()).toBe(true);
  expect((await (await request.get(api + '/exposures')).json()).data[0].taken).toEqual([1, 0]);
  await button('Resume').click();
  await expect(button('Pause')).toBeVisible();
  expect(errors).toEqual([]);
});
