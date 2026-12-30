import { expect, type Page } from '@playwright/test';
import { test } from './simulator';

const fits = async (page: Page) => {
  expect(await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth)).toBeLessThanOrEqual(1);
};

test('intervene with the panel between lights, take a flat and resume', async ({ simulator, page, request }) => {
  await simulator.shutdown();
  await simulator.start('editable');
  const api = simulator.url + '/api/v1';
  const button = (name: string) => page.getByRole('button', { name, exact: true });
  const command = (id: string, data: object) => request.post(api + '/devices/' + id + '/commands', { data });
  const state = async (id: string) => (await (await request.get(api + '/devices')).json())
    .data.find((s: { id: string }) => s.id === id)?.state;
  await page.goto(simulator.url + '/#/setup');
  await page.getByLabel('Flat panel', { exact: true }).check();
  await fits(page);
  await button('Save & connect').click();
  await expect(page).toHaveURL(/#\/devices$/);
  const card = page.locator('.device-cover_calibrator');
  await expect(card).toContainText('0 / 4096');
  await expect(card).toContainText('Open');
  await fits(page);

  await expect.poll(async () => !!(await state('mount'))).toBe(true);
  if (!(await state('mount')).parked) {
    await expect(button('Close cover')).toBeDisabled();
    expect((await command('mount', { command: 'park' })).ok()).toBe(true);
  }
  await expect(button('Close cover')).toBeEnabled();

  await page.goto(simulator.url);
  const step = page.getByRole('listitem', { name: 'Step 1' });
  await step.getByLabel('Seconds').fill('3');
  await step.getByLabel('Frames').fill('2');
  await button('Start run').click();
  const current = page.locator('.run-now strong');
  await expect(current).toContainText('Exposing');
  const blocked = await command('panel', { command: 'cover', open: false });
  expect(blocked.ok()).toBe(false);
  expect(await blocked.text()).toContain('Pause the run first');
  await button('Pause').click();
  await expect(current).toContainText('Paused');

  const panel = page.getByRole('region', { name: 'Simulated panel' });
  await expect(panel).toContainText('Cover open · Lamp off');
  await button('Close cover').click();
  await expect(button('Stop panel')).toBeEnabled();
  await expect(panel).toContainText('Cover closed');
  const level = panel.getByLabel('Brightness');
  await level.fill('4097');
  await expect(button('Lamp on')).toBeDisabled();
  await level.fill('1536');
  await button('Lamp on').click();
  await expect(panel).toContainText('Lamp 1536');
  await expect(button('Open cover')).toBeDisabled();
  await expect(button('Lamp off')).toBeEnabled();
  await fits(page);
  await expect(button('Resume')).toBeDisabled();
  await expect(button('Step')).toBeDisabled();
  await expect(page.locator('.run-actions')).toContainText('Turn lamp off');
  for (const action of ['resume', 'step']) {
    const res = await request.post(api + '/exposures/main-camera/' + action);
    expect(res.ok()).toBe(false);
    expect(await res.text()).toContain('Turn off the lamp and open the cover');
  }
  await expect(current).toContainText('Paused');

  const manual = page.locator('.manual .exposure');
  await expect(button('Test frame')).toBeDisabled();
  await expect(button('Loop')).toBeDisabled();
  await manual.getByLabel('Type').selectOption('flat');
  await expect(button('Test frame')).toBeEnabled();
  await manual.getByLabel('Seconds').fill('0.5');
  const taken = page.waitForResponse(r => r.url().endsWith('/main-camera/commands') && r.request().method() === 'POST');
  await button('Test frame').click();
  expect((await taken).ok()).toBe(true);
  await expect.poll(async () => (await state('main-camera')).last_frame.image_type).toBe('flat');
  await button('Lamp off').click();
  await expect.poll(async () => (await state('panel')).brightness).toBe(0);
  await expect(panel.getByRole('heading')).toContainText('Lamp off');
  await expect(page.locator('.run-actions')).toContainText('Open cover');
  await button('Open cover').click();
  await expect(panel).toContainText('Cover open · Lamp off');
  await button('Resume').click();
  await expect(current).toHaveText('Run complete');
  await fits(page);
  expect((await (await request.get(api + '/captures')).json()).data).toHaveLength(2);
});

test('Stop extinguishes the panel and reports a cover halted mid-travel', async ({ simulator, page, request }) => {
  await simulator.shutdown();
  await simulator.start('editable');
  const api = simulator.url + '/api/v1';
  const button = (name: string) => page.getByRole('button', { name, exact: true });
  const state = async (id: string) => (await (await request.get(api + '/devices')).json())
    .data.find((s: { id: string }) => s.id === id)?.state;
  await page.goto(simulator.url + '/#/setup');
  await page.getByLabel('Flat panel', { exact: true }).check();
  await button('Save & connect').click();
  await expect(page).toHaveURL(/#\/devices$/);
  await expect.poll(async () => !!(await state('mount'))).toBe(true);
  if (!(await state('mount')).parked) {
    await button('Park').click();
  }
  await button('Close cover').click();
  await expect(button('Open cover')).toBeEnabled();
  const card = page.locator('.device-cover_calibrator');
  await card.getByLabel('Brightness').fill('24');
  await button('Lamp on').click();
  await expect.poll(async () => (await state('panel')).brightness).toBe(24);
  await button('Stop').click();
  await expect(page.locator('.stop-result')).toContainText('panel');
  await expect.poll(async () => (await state('panel')).brightness).toBe(0);
  await button('Open cover').click();
  await expect(button('Stop panel')).toBeVisible();
  await button('Stop').click();
  const notice = page.locator('.stop-result');
  await expect(notice).toContainText('Simulated panel may not have stopped');
  await expect(notice.getByRole('button')).toHaveCSS('white-space', 'nowrap');
  await fits(page);
  await expect.poll(async () => (await state('panel')).cover).toBe('unknown');
  await expect(button('Lamp on')).toBeDisabled();
  await button('Open cover').click();
  await expect.poll(async () => (await state('panel')).cover).toBe('open');
  await fits(page);
});

test('restore automatic panel flats across restart and keep one XISF per accepted frame', async ({ simulator, page, request }) => {
  await simulator.shutdown();
  await simulator.start('editable');
  const api = simulator.url + '/api/v1';
  const button = (name: string) => page.getByRole('button', { name, exact: true });
  const state = async (id: string) => (await (await request.get(api + '/devices')).json())
    .data.find((s: { id: string }) => s.id === id)?.state;
  const park = async () => {
    await expect.poll(async () => !!(await state('mount'))).toBe(true);
    if (!(await state('mount')).parked) {
      const reply = await request.post(api + '/devices/mount/commands', { data: { command: 'park' } });
      expect(reply.ok()).toBe(true);
    }
    await expect.poll(async () => (await state('mount')).parked).toBe(true);
  };
  await page.goto(simulator.url + '/#/setup');
  await page.getByLabel('Flat panel', { exact: true }).check();
  await page.getByRole('combobox', { name: 'Local files' }).selectOption('xisf');
  await button('Save & connect').click();
  await expect(page).toHaveURL(/#\/devices$/);
  await park();
  await button('Close cover').click();
  await expect(button('Open cover')).toBeEnabled();
  await page.goto(simulator.url);
  const step = page.getByRole('listitem', { name: 'Step 1' });
  await step.getByLabel('Type').selectOption('flat');
  await step.getByLabel('Frames').fill('2');
  await step.getByLabel('Flat source').selectOption('panel');
  await step.getByLabel('Start (s)').fill('2');
  await expect(button('Start run')).toBeDisabled();
  const level = step.getByLabel('Lamp');
  await expect(level).toHaveAttribute('placeholder', 'Manual');
  await level.fill('4097');
  await expect(button('Start run')).toBeDisabled();
  await level.fill('1536');
  await expect(button('Test frame')).toHaveCount(0);
  await expect(button('Panel controls')).toBeEnabled();
  await step.getByLabel('Flat source').selectOption('twilight');
  await expect(level).toBeHidden();
  await step.getByLabel('Flat source').selectOption('panel');
  await expect(level).toHaveValue('1536');
  await fits(page);
  await button('Start run').click();
  const current = page.locator('.run-now strong');
  await expect(current).toContainText('Test flat');
  await expect.poll(async () => (await state('panel')).brightness).toBe(1536);
  await button('Pause').click();
  await expect(current).toContainText('Paused');
  expect((await state('panel')).brightness).toBe(0);
  // Pause flushes the final lamp state before the periodic sample is due.
  const journal = (await (await request.get(api + '/journal?limit=80')).json()).data;
  const pause = journal.find((e: { record: { kind: string } }) => e.record.kind === 'exposure_run');
  expect(pause.record.run.stage.stage).toBe('paused');
  await expect.poll(async () => (await (await request.get(api + '/recovery')).json()).data.checkpoint_at_ms)
    .toBeGreaterThanOrEqual(pause.at_ms);

  await simulator.stop();
  await expect(page.getByText(/Connection lost/)).toBeVisible();
  await simulator.start('saved');
  await expect(page.getByText(/Connection lost/)).toHaveCount(0);
  await expect(page.locator('.run-actions')).toContainText('Close cover');
  await expect(button('Resume')).toBeDisabled();
  expect((await state('panel')).brightness).toBe(0);
  await button('Sequence').click();
  await button('Panel controls').click();
  await expect(page.locator('.optical-panel')).toBeFocused();
  await expect(button('Close cover')).toBeInViewport({ ratio: 1 });
  const restart = page.getByRole('region', { name: 'Restart' });
  await expect(restart).toContainText('Review equipment');
  await park();
  await button('Close cover').click();
  await expect(button('Open cover')).toBeVisible();
  await restart.getByRole('button', { name: 'Review' }).click();
  await button('Recheck').click();
  await expect(restart).toContainText('Rig checked');
  await button('Resume').click();
  await expect(current).toHaveText('Run complete', { timeout: 45_000 });
  expect((await state('panel')).brightness).toBe(0);
  const captures = (await (await request.get(api + '/captures')).json()).data;
  expect(captures).toHaveLength(2);
  for (const entry of captures) {
    expect(entry.record.file).toMatch(/\.xisf$/);
    expect(entry.record.frame.panel_brightness).toBe(1536);
  }
  await button('Frame history').click();
  await page.getByRole('dialog').getByRole('button', { name: /#/ }).first().click();
  await expect(page.getByText(/^Saved #/)).toBeVisible();
  await page.locator('.frame-info > summary').click();
  const facts = page.getByLabel('Frame details');
  await expect(facts).toContainText('Panel · Accepted');
  await expect(facts).toContainText('Lamp1536');
  await fits(page);
});
