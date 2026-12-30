import { expect } from '@playwright/test';
import { randomUUID } from 'node:crypto';
import { writeFile } from 'node:fs/promises';
import { resolve } from 'node:path';
import { serveLive } from './live-proxy';
import { test } from './simulator';

// Guard and a path-stripping reverse proxy on one origin. The relay, daemon,
// drivers, browser, image path, cookies, WebSocket and SSE are the real ones.
async function serveGuard() {
  const rig = randomUUID();
  const profile = randomUUID();
  const token = 'psfdrc_' + 'a'.repeat(64);
  const auth = { signedIn: true, online: true, role: 'read_only' };
  const proxy = await serveLive(async (path, req, res) => {
    const reply = (data: unknown, status = 200) => {
      res.writeHead(status, { 'content-type': 'application/json' });
      res.end(JSON.stringify({ data, success: status === 200, error: status === 422 ? 'No plan' : null }));
    };
    if (!auth.online) return reply(null, 503);
    if (path === '/api/auth/status') {
      return reply({ authentication_required: true, authenticated: auth.signedIn &&
        req.headers.cookie === 'psf_guard_session_3000=browser', role: auth.role, username: 'Tess' });
    }
    const root = '/api/director/v1/rigs/' + rig + '/';
    if (!path.startsWith(root) || req.headers.authorization !== 'Bearer ' + token ||
        req.headers['x-psf-director-profile'] !== profile) return reply(null, 401);
    let body = '';
    for await (const part of req) body += part;
    switch (path.slice(root.length).split('?')[0]) {
      case 'equipment-reports': return reply({ report_id: JSON.parse(body).report_id, accepted_revision: 1 });
      case 'status': return reply({ received_at_ms: Date.now() });
      case 'program': return reply(null, 422);
      case 'uploads': return reply({ enabled: false });
      default: return reply(null, 404);
    }
  }, '/guard');
  return {
    ...proxy, auth, url: proxy.address + '/capture/rigs/' + rig + '/',
    file: JSON.stringify({
      profile_id: profile, pairing: { address: proxy.address, coordinator_instance_id: randomUUID(),
        catalog_id: randomUUID(), rig_id: rig, client_id: randomUUID(), token },
    }),
  };
}

test('Guard Live follows the local grant and survives an outage during a paused run', async ({ page, simulator }) => {
  const guard = await serveGuard();
  const errors: string[] = [];
  page.on('pageerror', error => errors.push(error.message));
  try {
    await simulator.shutdown();
    await writeFile(resolve(simulator.directory, 'director.json'), guard.file);
    await simulator.start();
    await page.goto(simulator.url + '/#/plan');
    await page.getByText('Live access', { exact: true }).click();
    const panel = page.getByRole('form', { name: 'Live access' });
    const button = (name: string) => page.getByRole('button', { name, exact: true });
    const fits = async () => {
      const overflow = await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth);
      expect(overflow).toBeLessThanOrEqual(1);
    };
    await expect(panel.getByRole('status')).toHaveText('Off');
    await panel.getByText('Add user').click();
    await panel.getByLabel('Guard user').fill('Tess');
    await expect(panel.getByLabel('Role')).toHaveValue('view');
    await panel.getByLabel('Role').selectOption('operate');
    await fits();
    await panel.getByText('Save', { exact: true }).click();
    await expect(panel.getByRole('status')).toHaveText('Connected');
    await expect(panel.getByRole('link', { name: 'Open Live' })).toHaveAttribute('href', guard.url);

    await page.goto(guard.url);
    await expect(page.getByRole('heading', { name: 'Sign in to PSF Guard' })).toBeVisible();
    await page.context().addCookies([{ name: 'psf_guard_session_3000', value: 'browser', url: guard.origin }]);
    await page.getByRole('link', { name: 'Retry' }).click();
    await expect(page.locator('.view-only')).toHaveText('View only');
    await expect(button('Start run')).toHaveCount(0);
    await expect(page.locator('.stop-button')).toHaveCount(0);
    await page.getByRole('link', { name: 'Setup', exact: true }).click();
    await expect(page.locator('.account-line')).toContainText('PSF Guard · Tess');
    await expect(button('Pair phone')).toHaveCount(0);
    await page.getByRole('link', { name: 'Run', exact: true }).click();
    await fits();

    guard.auth.role = 'read_write';
    await expect(button('Test frame')).toBeEnabled({ timeout: 25_000 });
    await button('Test frame').click();
    const preview = page.getByRole('img', { name: /^Frame / });
    await expect(preview).toHaveJSProperty('naturalWidth', 800);
    await button('100%').click();
    await expect(page.locator('.frame-tile').first()).toHaveJSProperty('naturalWidth', 768);
    await button('Fit').click();
    const step = page.getByRole('listitem', { name: 'Step 1' });
    await step.getByLabel('Seconds').fill('2');
    await step.getByLabel('Frames').fill('2');
    await button('Start run').click();
    await expect(page.locator('.run-now strong')).toContainText('Exposing');
    await button('Pause').click();
    await expect(button('Resume')).toBeEnabled();
    const saved = page.getByRole('progressbar', { name: 'Frames taken' });
    await expect(saved).toHaveJSProperty('value', 1);
    await fits();
    guard.auth.online = false;
    await expect(page.getByText(/Connection lost/)).toBeVisible();
    guard.auth.online = true;
    await expect(page.getByText(/Connection lost/)).toHaveCount(0, { timeout: 25_000 });
    await expect(page.locator('.run-now strong')).toHaveText('Paused');
    await button('Resume').click();
    await expect(page.locator('.run-now strong')).toHaveText('Run complete');
    await expect(saved).toHaveJSProperty('value', 2);
    await expect(preview).toBeVisible();

    guard.auth.signedIn = false;
    await expect(page.getByRole('link', { name: 'Open Guard' })).toBeVisible();
    await expect(preview).toHaveCount(0);
    await expect(page.getByLabel('Password')).toHaveCount(0);
    await page.goto(simulator.url + '/#/plan');
    await page.getByText('Live access', { exact: true }).click();
    await panel.getByText('Remove', { exact: true }).click();
    await panel.getByText('Save', { exact: true }).click();
    await expect(panel.getByRole('status')).toHaveText('Off');
    expect(errors).toEqual([]);
  } finally {
    await guard.close();
  }
});
