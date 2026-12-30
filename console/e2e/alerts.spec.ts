import { expect } from '@playwright/test';
import { once } from 'node:events';
import { writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { resolve } from 'node:path';
import { test } from './simulator';

test('deliver run alerts to a local receiver while the console is closed', async ({ page, simulator, request }) => {
  await simulator.shutdown();
  const seen: { title: string; id: string; rig: string; level: string }[] = [];
  const server = createServer((req, res) => {
    if (req.method !== 'POST' || req.url !== '/private-path' || req.headers.authorization !== 'Bearer private-token') {
      res.writeHead(403).end();
      return;
    }
    let body = '';
    req.setEncoding('utf8');
    req.on('data', data => { body += data; });
    req.on('end', () => {
      const event = JSON.parse(body);
      seen.push(event);
      res.writeHead(event.level === 'test' ? 503 : 200).end('private reply');
    });
  });
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
  try {
    const address = server.address();
    if (!address || typeof address === 'string') throw new Error('Missing receiver');
    await writeFile(resolve(simulator.directory, 'alerts.json'), JSON.stringify({
      url: 'http://127.0.0.1:' + address.port + '/private-path', bearer: 'private-token', rig: 'Pier 1',
    }));
    await simulator.start();
    const alerts = simulator.url + '/#/journal?view=alerts';
    await page.goto(alerts);
    const health = page.locator('.rig-alerts');
    const send = page.getByRole('button', { name: 'Send test' });
    await expect(health).toContainText('Ready');
    await send.click();
    await expect(health).toContainText('HTTP 503');
    await expect(health).toContainText('Test failed');
    await expect(health).not.toContainText('private');
    await expect(send).toBeDisabled();
    expect(await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth)).toBeLessThanOrEqual(1);

    await page.goto('about:blank');
    const data = { camera: 'main-camera', steps: [{ seconds: 0.2, count: 2, image_type: 'light' }] };
    expect((await request.post(simulator.url + '/api/v1/exposures', { data })).ok()).toBe(true);
    await expect.poll(() => seen.map(s => s.title)).toEqual(['Test alert', 'Run complete']);
    expect(JSON.stringify(seen)).not.toContain('private');
    expect(seen[1].rig).toBe('Pier 1');
    expect(seen[1].level).toBe('done');
    expect(seen[0].id).not.toBe(seen[1].id);
    await page.goto(alerts);
    await expect(health).toContainText('1 sent · 1 failed · 0 dropped');
    await expect(health).not.toContainText('HTTP 503');
    await expect(health).not.toContainText('Test failed');
    await expect(health).toContainText('Last sent');
    const status = await request.get(simulator.url + '/api/v1/alerts');
    expect(await status.text()).not.toContain('private');
    expect(seen).toHaveLength(2);
    expect(await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth)).toBeLessThanOrEqual(1);

    await page.goto('about:blank');
    const api = simulator.url + '/api/v1';
    const changed = Date.now();
    expect((await request.post(api + '/devices/main-camera/commands', {
      data: { command: 'set_camera', gain: 144, offset: null },
    })).ok()).toBe(true);
    await expect.poll(async () => (await (await request.get(api + '/recovery')).json()).data.checkpoint_at_ms)
      .toBeGreaterThan(changed);
    await simulator.stop();
    await simulator.start();
    await expect.poll(() => seen.map(s => s.title)).toEqual(['Test alert', 'Run complete', 'Restart review']);
    expect(seen[2].level).toBe('hold');
    expect(JSON.stringify(seen[2])).not.toMatch(/private|gain|main-camera|144\s*°/i);
  } finally {
    server.close();
    server.closeAllConnections();
  }
});
