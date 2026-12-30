import { expect } from '@playwright/test';
import { once } from 'node:events';
import { createServer } from 'node:http';
import { test } from './simulator';

test('follow the mount, stop on rain and verify the dome after a process loss', async ({ page, request, simulator }) => {
  const api = simulator.url + '/api/v1';
  const button = (name: string) => page.getByRole('button', { name, exact: true });
  const status = page.getByRole('region', { name: 'Dome follow' });
  const fits = async () => expect(await page.evaluate(
    () => document.documentElement.scrollWidth - window.innerWidth,
  )).toBeLessThanOrEqual(1);
  const changes: string[] = [];
  const errors: string[] = [];
  page.on('pageerror', e => errors.push(e.message));
  let safe = true;
  let slaved = false;
  const server = createServer((req, res) => {
    const url = new URL(req.url!, 'http://localhost');
    const method = url.pathname.split('/').pop();
    let body = '';
    req.setEncoding('utf8');
    req.on('data', data => { body += data; });
    req.on('end', () => {
      const params = req.method === 'PUT' ? new URLSearchParams(body) : url.searchParams;
      if (req.method === 'PUT') {
        const value = params.get('Slaved');
        changes.push(method + '=' + value);
        if (method !== 'slaved') { res.writeHead(404).end(); return; }
        slaved = value === 'true';
      }
      const values: Record<string, unknown> = {
        interfaceversion: 1, connected: true, canslave: true, slaved, slewing: false,
        shutterstatus: 0, issafe: safe,
      };
      if (!method || !Object.hasOwn(values, method)) { res.writeHead(404).end(); return; }
      res.writeHead(200, { 'Content-Type': 'application/json' }).end(JSON.stringify({
        Value: req.method === 'PUT' ? null : values[method], ErrorNumber: 0, ErrorMessage: '', ServerTransactionID: 1,
        ClientTransactionID: Number(params.get('ClientTransactionID')),
      }));
    });
  });
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
  try {
    const host = server.address();
    if (!host || typeof host === 'string') throw new Error('No local simulator');
    const address = 'http://127.0.0.1:' + host.port;
    const timing = {
      poll_seconds: 0.2, timeout_seconds: 1, attempts: 1, safe_readings: 1,
      unsafe_readings: 1, failed_checks: 1, max_age_seconds: 5, hold_seconds: 0,
    };
    const saved = await request.put(api + '/safety/settings', { data: {
      resume_minutes: 0,
      sources: [
        { name: 'Weather', kind: 'monitor', response: 'hold', address, timing },
        { name: 'North', kind: 'roof', response: 'hold', address, timing, simulated: true },
      ],
    } });
    expect(saved.ok(), await saved.text()).toBe(true);
    await page.goto(simulator.url + '/#/safety');
    await expect(page.getByRole('heading', { name: 'North' })).toBeVisible();
    await expect(status).toHaveCount(0);
    await page.locator('.plan-settings > summary').click();
    const form = page.getByRole('form', { name: 'Safety settings' });
    await form.getByLabel('Allow dome following').check();
    await form.getByRole('button', { name: 'Save', exact: true }).click();
    await expect(button('Follow dome')).toBeEnabled();
    expect((await request.post(api + '/safety/follow/check', { data: { dome: 'North' } })).status()).toBe(403);
    await page.locator('.plan-settings > summary').click();
    await button('Follow dome').click();
    const check = page.getByRole('region', { name: 'Confirm following' });
    await expect(check).toContainText('Weather');
    await expect(check).toContainText('Open');
    await check.scrollIntoViewIfNeeded();
    await fits();
    await check.getByRole('button', { name: 'Cancel' }).click();
    expect(changes).toEqual([]);
    const begin = async () => {
      await button('Follow dome').click();
      await button('Confirm follow').click();
      await expect(status).toContainText('Following');
      await expect(button('End follow')).toBeEnabled();
      await fits();
    };
    await begin();
    await button('End follow').click();
    await expect(button('Follow dome')).toBeEnabled();
    await begin();
    safe = false;
    await expect(status).toContainText('Review stop');
    expect(changes).toEqual(['slaved=true', 'slaved=false', 'slaved=true', 'slaved=false']);
    safe = true;
    await button('Verify stop').click();
    await begin();
    await page.goto('about:blank');
    await simulator.stop();
    await simulator.start();
    await page.goto(simulator.url + '/#/safety');
    await expect(status).toContainText('Stop unconfirmed');
    await expect(button('Verify stop')).toHaveCount(0);
    await expect(button('End follow')).toHaveCount(0);
    await fits();
    expect(slaved).toBe(true);
    // Keep the controller active until the first equipment check commits.
    // An earlier manual stop can legitimately reach Review on that check.
    await expect.poll(async () => (await (await request.get(api + '/recovery')).json()).data.phase).toBe('blocked');
    slaved = false; // The operator switched it off at the controller.
    await button('Verify stop').click();
    await expect(status).toContainText('Follow off');
    await page.goto(simulator.url + '/#/run');
    const recovery = page.getByRole('region', { name: 'Restart' });
    await recovery.getByRole('button', { name: 'Review', exact: true }).click();
    await expect(recovery).toContainText('Dome follow');
    await expect(recovery).toContainText('Recheck North');
    await expect(recovery).toContainText('Previous');
    await expect(recovery).toContainText('Checked');
    await expect(recovery).not.toContainText('North changed');
    await expect(recovery).not.toContainText('Check Safety');
    await fits();
    await recovery.getByRole('button', { name: 'Recheck' }).click();
    await expect(recovery).toContainText('North follow interrupted');
    await recovery.getByRole('button', { name: 'Use current' }).click();
    await expect(recovery).toContainText('Equipment accepted');
    expect(changes).toHaveLength(5);
    expect(errors).toEqual([]);
  } finally {
    server.close();
    server.closeAllConnections();
  }
});
