import { expect, type APIResponse } from '@playwright/test';
import { execFile, spawn } from 'node:child_process';
import { randomBytes } from 'node:crypto';
import { once } from 'node:events';
import { mkdir, unlink, writeFile } from 'node:fs/promises';
import { resolve } from 'node:path';
import { promisify } from 'node:util';
import { serveLive } from './live-proxy';
import { port, test } from './simulator';

async function data(response: APIResponse) {
  const reply = await response.json();
  expect(response.status(), reply.error).toBe(200);
  expect(reply.success, reply.error).toBe(true);
  return reply.data;
}

// Optional end-to-end test with PSF Guard itself and the Live dashboard
// patch. Use only fresh catalogs, explicitly isolated registries and a
// simulator rig. Keep the short-lived test credentials out of traces.
const cli = process.env.PSF_TEST_GUARD_CLI;
if (cli) {
  test.use({ trace: 'off' });
  test('open the paired rig from the Guard dashboard and capture a light', async ({ page, simulator }) => {
    const home = resolve(simulator.directory, 'guard');
    const catalog = resolve(home, 'Dome.sqlite');
    const images = resolve(home, 'images');
    const cache = resolve(home, 'cache');
    await Promise.all([mkdir(images, { recursive: true }), mkdir(cache, { recursive: true })]);
    const user = 'observer';
    const password = randomBytes(24).toString('hex');
    const secret = resolve(home, 'login');
    const registry = resolve(home, 'live.json');
    const options = { cwd: home, windowsHide: true };
    const binary = resolve(cli);
    await promisify(execFile)(binary, ['create-db', '--no-register', catalog, images], options);
    await writeFile(secret, password, { mode: 0o600 });
    await promisify(execFile)(binary, ['users', 'add', user, '--role', 'read-write',
      '--password-file', secret, '--registry', registry], options);
    await promisify(execFile)(binary, ['users', 'add', 'viewer', '--role', 'read-only',
      '--password-file', secret, '--registry', registry], options);
    await unlink(secret);
    const backend = await port();
    const child = spawn(binary, ['server', '--host', '127.0.0.1', '--port', String(backend),
      '--registry', registry, '--cache-dir', cache, catalog, images],
      { ...options, stdio: ['ignore', 'pipe', 'pipe'] });
    const output: Buffer[] = [];
    child.stdout.on('data', chunk => output.push(chunk));
    child.stderr.on('data', chunk => output.push(chunk));
    await once(child, 'spawn');
    const proxy = await serveLive(backend);
    try {
      const { request } = page.context();
      const api = proxy.origin + '/api';
      const headers = { origin: proxy.origin };
      await expect.poll(async () => {
        if (child.exitCode !== null) throw new Error(Buffer.concat(output).toString().slice(-2000));
        try { return (await request.get(api + '/auth/status', { timeout: 1000 })).ok(); }
        catch { return false; }
      }, { timeout: 30_000 }).toBeTruthy();
      const signed = await data(await request.post(api + '/auth/login', { headers, data: { username: user, password } }));
      expect(signed.authenticated).toBe(true);
      const director = api + '/director/v1';
      await data(await request.get(director + '/plans'));
      const rigs = await data(await request.get(director + '/rigs/status'));
      expect(rigs).toHaveLength(1);
      const id = rigs[0].rig.id;
      const root = director + '/catalogs/' + encodeURIComponent(rigs[0].catalog_slug);
      const { coordinator_instance_id, catalog_id } = await data(await request.get(root + '/rig/plugin'));
      const issued = await data(await request.post(director + '/rigs/' + id + '/pairing-token',
        { headers, data: { coordinator_instance_id, catalog_id } }));
      const local = simulator.url + '/api/v1';
      await data(await request.post(local + '/director/pair', {
        headers: { origin: simulator.url }, data: { address: proxy.address, code: issued.pairing_token },
      }));
      const status = await data(await request.get(local + '/live'));
      await data(await request.put(local + '/live', {
        headers: { origin: simulator.url },
        data: { client_id: status.access.client_id, users: [{ username: user, role: 'operate' }, { username: 'viewer', role: 'operate' }] },
      }));
      await expect.poll(async () => (await data(await request.get(local + '/live'))).connected).toBeTruthy();
      await page.goto(proxy.origin + '/#/rigs');
      const launch = page.getByRole('link', { name: 'Open console' });
      await expect(launch).toHaveAttribute('href', 'capture/rigs/' + id + '/');
      const opened = page.context().waitForEvent('page');
      await launch.click();
      const consolePage = await opened;
      const step = consolePage.getByRole('listitem', { name: 'Step 1' });
      await step.getByLabel('Seconds').fill('0.25');
      await step.getByLabel('Frames').fill('1');
      await consolePage.getByRole('button', { name: 'Start run' }).click();
      await expect(consolePage.locator('.run-now strong')).toHaveText('Run complete');
      await expect(consolePage.getByRole('img', { name: /^Frame / })).toHaveJSProperty('naturalWidth', 800);
      expect(await data(await request.get(local + '/captures'))).toHaveLength(1);
      expect((await request.post(api + '/auth/logout', { headers })).status()).toBe(204);
      await expect(consolePage.getByRole('link', { name: 'Open Guard' })).toBeVisible();
      await expect(consolePage.getByRole('img', { name: /^Frame / })).toHaveCount(0);
      await data(await request.post(api + '/auth/login', { headers, data: { username: 'viewer', password } }));
      await consolePage.getByRole('link', { name: 'Retry' }).click();
      await expect(consolePage.getByText('View only')).toBeVisible();
      await expect(consolePage.getByRole('img', { name: /^Frame / })).toHaveJSProperty('naturalWidth', 800);
      await expect(consolePage.locator('.stop-button')).toHaveCount(0);
      await expect(consolePage.getByRole('button', { name: 'Start run' })).toHaveCount(0);
      await consolePage.close();
    } finally {
      await proxy.close();
      if (child.exitCode === null && child.signalCode === null) {
        const ended = once(child, 'exit');
        child.kill('SIGKILL');
        await ended;
      }
    }
  });
}
