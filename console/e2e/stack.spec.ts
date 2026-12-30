import { rename } from 'node:fs/promises';
import { resolve, sep } from 'node:path';
import { expect } from '@playwright/test';
import { test } from './simulator';

test('stack through a pause, change filters and recover a missing light', async ({ page, simulator, request }) => {
  const button = (name: string) => page.getByRole('button', { name, exact: true });
  const captures = async () => (await (await request.get(simulator.url + '/api/v1/captures')).json()).data;
  const counts = page.locator('.stack-counts');
  const image = page.getByRole('img', { name: /^Stack of / });
  const fits = async () => expect(await page.evaluate(() =>
    document.documentElement.scrollWidth - window.innerWidth)).toBeLessThanOrEqual(1);
  await page.goto(simulator.url);
  const first = page.getByRole('listitem', { name: 'Step 1' });
  await first.getByLabel('Seconds').fill('2');
  await first.getByLabel('Frames').fill('2');
  await first.getByLabel('Filter').selectOption('L');
  await button('Add step').click();
  const last = page.getByRole('listitem', { name: 'Step 2' });
  await last.getByLabel('Filter').selectOption('R');
  await last.getByLabel('Seconds').fill('2');
  await last.getByLabel('Frames').fill('1');
  await button('Start run').click();
  await expect(page.locator('.run-now strong')).toContainText('Exposing');
  await button('Pause').click();
  await expect(button('Step')).toBeEnabled();
  await expect.poll(async () => (await captures()).length).toBe(1);
  await button('Stack').click();
  await expect(counts).toContainText('1 light', { timeout: 30_000 });
  await expect(image).toHaveJSProperty('naturalWidth', 800);
  await expect(button('Resume')).toBeEnabled();
  await fits();
  const firstId = (await captures())[0].record.issued;
  await page.route('**/api/v1/captures/*/stack', route => route.fulfill({
    status: 500, json: { success: false, data: null, error: 'Stack timed out', code: 'internal' },
  }), { times: 1 });
  await button('Step').click();
  await expect(page.locator('.stack-error')).toContainText('Stack timed out · Showing #' + firstId);
  await expect(image).toHaveJSProperty('naturalWidth', 800);
  await expect(counts).toContainText('1 light');
  await expect(button('Resume')).toBeEnabled();
  await fits();
  await button('Retry').click();
  await expect(page.locator('.stack-error')).toHaveCount(0);
  await expect(counts).toContainText('2 lights');
  await expect(counts).toContainText('4 s');
  await expect(page.getByRole('progressbar', { name: 'Frames taken' })).toHaveJSProperty('value', 2);
  await expect(button('Resume')).toBeEnabled();
  await fits();
  await button('Resume').click();
  await expect(page.locator('.run-now strong')).toHaveText('Run complete');
  await expect(counts).toContainText('1 light', { timeout: 30_000 });
  await expect(counts).toContainText('R');
  await button('Single').click();
  await expect(page.getByRole('img', { name: /^Frame / })).toHaveJSProperty('naturalWidth', 800);
  await fits();

  const frames = await captures();
  expect(frames).toHaveLength(3);
  const light = frames[1].record;
  const url = () => simulator.url + '/api/v1/captures/' + light.issued + '/stack';
  const rebuilt = await request.get(url());
  expect(rebuilt.headers()['cache-control']).toContain('no-store');
  expect((await rebuilt.json()).data).toMatchObject({
    id: light.issued, first_id: frames[2].record.issued, accepted: 2, exposure_seconds: 4, skipped: 0,
  });
  const duplicate = await request.get(url());
  expect((await duplicate.json()).data).toMatchObject({ id: light.issued, accepted: 2, skipped: 0 });
  await page.goto('about:blank');
  await simulator.stop();
  const root = resolve(simulator.directory, 'images');
  const path = resolve(root, frames[2].record.file);
  expect(path.startsWith(root + sep)).toBe(true);
  await rename(path, path + '.missing');
  await simulator.start();
  await page.goto(simulator.url + '/#/run?capture=' + light.issued);
  await expect(page.getByText('Saved #' + light.issued)).toBeVisible();
  await button('Stack').click();
  await expect(counts).toContainText('1 light', { timeout: 30_000 });
  await expect(counts).toContainText('1 skipped');
  await expect(image).toHaveJSProperty('naturalWidth', 800);
  expect((await captures()).length).toBe(3);
  await button('Single').click();
  await expect(button('Check file')).toBeEnabled();
  await fits();
  await button('Live').click();
  await expect(page.getByText('Last saved')).toBeVisible();
  await expect(page.getByText('Saved #' + light.issued)).toBeHidden();
});
