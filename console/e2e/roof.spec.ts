import { expect } from '@playwright/test';
import { once } from 'node:events';
import { createServer } from 'node:http';
import { test } from './simulator';

test('check clearance and confirm an attended roof opening', async ({ page, request, simulator }) => {
  const api = simulator.url + '/api/v1';
  const button = (name: string) => page.getByRole('button', { name, exact: true });
  const fits = async () => expect(await page.evaluate(
    () => document.documentElement.scrollWidth - window.innerWidth,
  )).toBeLessThanOrEqual(1);
  let shutter = 1;
  let weather = true;
  let opens = 0;
  let stops = 0;
  const roof = createServer((req, res) => {
    const url = new URL(req.url!, 'http://localhost');
    const method = url.pathname.split('/').pop();
    let body = '';
    req.setEncoding('utf8');
    req.on('data', data => { body += data; });
    req.on('end', () => {
      const params = req.method === 'PUT' ? new URLSearchParams(body) : url.searchParams;
      if (req.method === 'PUT') {
        if (method === 'openshutter') { opens++; shutter = 2; }
        else if (method === 'abortslew') { stops++; shutter = 1; }
        else { res.writeHead(404).end(); return; }
      }
      const values: Record<string, unknown> = {
        interfaceversion: 1, connected: true, cansetshutter: true, slewing: false,
        shutterstatus: shutter, issafe: weather, openshutter: null, abortslew: null,
      };
      if (!method || !Object.hasOwn(values, method)) { res.writeHead(404).end(); return; }
      res.writeHead(200, { 'Content-Type': 'application/json' }).end(JSON.stringify({
        Value: values[method], ErrorNumber: 0, ErrorMessage: '', ServerTransactionID: 1,
        ClientTransactionID: Number(params.get('ClientTransactionID')),
      }));
    });
  });
  roof.listen(0, '127.0.0.1');
  await once(roof, 'listening');
  try {
    const host = roof.address();
    if (!host || typeof host === 'string') throw new Error('No local simulator');
    const address = 'http://127.0.0.1:' + host.port;
    const timing = {
      poll_seconds: 0.2, timeout_seconds: 1, attempts: 1, safe_readings: 1,
      unsafe_readings: 1, failed_checks: 1, max_age_seconds: 5, hold_seconds: 0,
    };
    const state = async () => (await (await request.get(api + '/devices')).json())
      .data.find((s: { id: string }) => s.id === 'mount')?.state;
    await expect.poll(async () => !!(await state())).toBe(true);
    if (!(await state()).parked) {
      expect((await request.post(api + '/devices/mount/commands', { data: { command: 'park' } })).ok()).toBe(true);
    }
    await expect.poll(async () => (await state()).parked).toBe(true);
    const settings = {
      resume_minutes: 0,
      sources: [
        { name: 'Rain monitor', kind: 'monitor', response: 'hold', address, timing },
        { name: 'West roof', kind: 'roof', response: 'stop', address, timing, closes: true, simulated: true },
      ],
    };
    const saved = await request.put(api + '/safety/settings', { data: settings });
    expect(saved.ok(), await saved.text()).toBe(true);
    // A loopback API client alone cannot authorize an opening.
    expect((await request.post(api + '/safety/open/check', { data: { roof: 'West roof' } })).status()).toBe(403);
    await page.goto(simulator.url + '/#/safety');
    await expect(page.getByRole('heading', { name: 'West roof' })).toBeVisible();
    await expect(button('Open roof')).toHaveCount(0);
    await page.locator('.plan-settings > summary').click();
    const form = page.getByRole('form', { name: 'Safety settings' });
    await form.getByLabel('Allow opening').check();
    await form.getByRole('button', { name: 'Save', exact: true }).click();
    await expect(button('Open roof')).toBeEnabled();
    await page.locator('.plan-settings > summary').click();
    await button('Open roof').click();
    const prompt = page.getByRole('region', { name: 'Confirm roof' });
    await expect(prompt).toContainText('West roof');
    await expect(prompt).toContainText('Rain monitor');
    await expect(prompt).toContainText('Parked');
    await fits();
    await button('Cancel').click();
    expect(opens).toBe(0);
    await button('Open roof').click();
    await expect(prompt).toBeVisible();
    weather = false;
    await expect(prompt).toHaveCount(0);
    await expect(button('Open roof')).toBeDisabled();
    expect(opens).toBe(0);
    weather = true;
    await button('Open roof').click();
    await button('Confirm open').click();
    await expect.poll(() => opens).toBe(1);
    await expect(page.getByLabel('Safety now')).toContainText('Opening roof');
    await fits();
    await button('Stop').click();
    await expect.poll(() => stops).toBe(1);
    await expect(button('Open roof')).toBeEnabled();
    await button('Open roof').click();
    await button('Confirm open').click();
    await expect.poll(() => opens).toBe(2);
    shutter = 0;
    await expect(page.getByLabel('Safety now')).not.toContainText('Opening roof');
    await expect(page.getByLabel('Safety now').locator('.notice-good')).toHaveText('Safe');
    await expect(button('Open roof')).toHaveCount(0);
    expect(opens).toBe(2);
    await fits();
  } finally {
    await simulator.stop();
    roof.closeAllConnections();
    roof.close();
  }
});
