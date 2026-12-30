import { expect } from '@playwright/test';
import type { DeviceSummary, RecoveryReport } from '../src/api/types';
import { execFile } from 'node:child_process';
import { writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { promisify } from 'node:util';
import { captureExecutable, test } from './simulator';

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
  await expect(restart).toContainText('Capture restart');
  await expect(restart).toContainText('Gain 144');
  await expect(restart).toContainText('Gain 100');
  await expect(restart).toContainText('Interrupted · Exposure');
  await expect(restart).toContainText('1 saved');
  await expect(restart).toContainText('Step 2');
  await expect(restart).toContainText('Next · 2/2 · Light · 12 s');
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

test('identify an interrupted focus sweep before resuming', async ({ page, simulator, request }) => {
  const api = simulator.url + '/api/v1';
  const start = await request.post(api + '/autofocus', {
    data: { camera: 'main-camera', step: 80, seconds: 10, save: false },
  });
  expect(start.ok()).toBe(true);
  const position = (await start.json()).data.start_position;
  await expect.poll(async () => {
    const devices: DeviceSummary[] = (await (await request.get(api + '/devices')).json()).data;
    return devices.find(d => d.id === 'main-camera')?.running?.command;
  }).toEqual('expose');
  await simulator.stop();
  await simulator.start();
  await page.goto(simulator.url + '/#/run');
  const restart = page.getByRole('region', { name: 'Restart' });
  await expect(restart).toContainText('Review equipment');
  await expect(restart).toContainText('Check focus');
  await restart.getByRole('button', { name: 'Review', exact: true }).click();
  const af = restart.getByRole('link', { name: /Interrupted · Autofocus/ });
  await expect(af).toContainText('From ' + position);
  const report: RecoveryReport = (await (await request.get(api + '/recovery')).json()).data;
  const task = report.origin!.tasks![0];
  expect(task.task).toEqual({ kind: 'autofocus', start_position: position });
  await expect(af.locator('time')).toHaveAttribute('datetime', new Date(task.at_ms).toISOString());
  await expect(af).toHaveAttribute('href', '#/journal?entry=' + task.seq);
  await expect(restart.getByRole('link', { name: 'Simulated focuser', exact: true })).toBeVisible();
  await expect(restart.getByRole('button', { name: 'Use current' })).toBeEnabled();
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)).toBe(true);
  await af.click();
  await expect(page).toHaveURL(simulator.url + '/#/journal?entry=' + task.seq);
});

test('keep the last reading across two failed startups and link the missed start', async ({ simulator, page, request }) => {
  const run = promisify(execFile);
  const data = simulator.directory;
  const invalid = join(data, 'unavailable');
  const inspect = async () => JSON.parse((await run(captureExecutable(),
    ['recovery', '--data-dir', data, '--json'], { windowsHide: true })).stdout);
  await simulator.shutdown();
  const baseline = (await inspect()).current;
  expect(baseline.clean).toBe(true);
  await writeFile(invalid, 'not a folder');
  for (let i = 1; i <= 2; i++) {
    const attempt = run(captureExecutable(), ['run', '--data-dir', data, '--images', invalid, '--listen', '127.0.0.1:0',
      '--simulate'], { windowsHide: true, timeout: 15_000 });
    await expect(attempt).rejects.toThrow(/Could not open the image folder/);
    const stopped = await inspect();
    expect(stopped.starts_without_sample).toBe(i);
    expect(stopped.current).toEqual(baseline);
    expect(stopped.last_start.seq).toBeGreaterThan(baseline.through);
  }
  const last = (await inspect()).last_start;
  await simulator.start();
  await page.goto(simulator.url + '/#/run');
  const restart = page.getByRole('region', { name: 'Restart' });
  await expect(restart).toContainText('Review equipment');
  const report: RecoveryReport = (await (await request.get(simulator.url + '/api/v1/recovery')).json()).data;
  expect(report.origin?.restarts).toBe(3);
  expect(report.origin?.previous.at_ms).toBe(baseline.at_ms);
  expect(report.origin?.interrupted_start).toEqual(last);
  await restart.getByRole('button', { name: 'Review', exact: true }).click();
  await expect(restart).toContainText('3 restarts');
  const link = restart.getByRole('link', { name: /Incomplete start/ });
  await expect(link).toContainText('#' + last.seq);
  await expect(link).toHaveAttribute('href', new RegExp('/journal\\?entry=' + last.seq + '$'));
  await expect(page.getByRole('button', { name: 'Start run', exact: true })).toBeDisabled();
  expect(await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth)).toBeLessThanOrEqual(1);
  await link.click();
  await expect(page).toHaveURL(new RegExp('/journal\\?entry=' + last.seq + '$'));
});
