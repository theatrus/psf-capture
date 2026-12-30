import { expect } from '@playwright/test';
import { once } from 'node:events';
import { createServer } from 'node:http';
import { resolve } from 'node:path';
import { writeFile } from 'node:fs/promises';
import type { DeviceSummary } from '../src/api/types';
import { test } from './simulator';

// Use a separate ASCOM Telescope alongside the loopback camera. Its
// reference survives client reconnects, but Capture has no way to know.
async function telescope() {
  const writes: string[] = [];
  const state: Record<string, unknown> = {
    connected: true, name: 'Bench mount', interfaceversion: 3,
    equatorialsystem: 1, canslewasync: true, canfindhome: true,
    cansettracking: true, canpark: true, canunpark: true, canpulseguide: false,
    rightascension: 4.5, declination: 35, sideofpier: 1, siderealtime: 5,
    athome: false, tracking: false, atpark: false, slewing: false,
  };
  const server = createServer((req, res) => {
    if (!req.url?.startsWith('/api/v1/telescope/2/')) {
      res.writeHead(404).end();
      return;
    }
    const key = new URL(req.url, 'http://127.0.0.1').pathname.split('/').at(-1)!;
    res.setHeader('Content-Type', 'application/json');
    if (req.method === 'PUT') {
      writes.push(key);
      if (key === 'connected') state.connected = true;
      req.resume();
      res.end('{}');
    } else {
      res.end(JSON.stringify(key in state ? { Value: state[key] } : { ErrorNumber: 1024 }));
    }
  });
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
  const address = server.address();
  if (!address || typeof address === 'string') throw new Error('No mount');
  return {
    writes, address: '127.0.0.1:' + address.port,
    drop() { state.connected = false; },
    close() { server.close(); server.closeAllConnections(); },
  };
}


// A separate loopback camera. Exercise the real discovery and connection
// routes without UDP, a vendor SDK, or a view of the lab's network.
async function alpaca() {
  const width = 320;
  const height = 240;
  const image = Buffer.alloc(44 + width * height * 2);
  [1, 0, 0, 1, 44, 2, 8, 2, width, height, 0].forEach((word, i) => image.writeUInt32LE(word, i * 4));
  for (let i = 0; i < width * height; ++i) image.writeUInt16LE(i % 65536, 44 + i * 2);
  let started = 0;
  const state: Record<string, unknown> = {
    connected: true, name: 'Bench camera', interfaceversion: 4, camerastate: 0,
    cameraxsize: width, cameraysize: height, sensortype: 0, cansetccdtemperature: false,
    canabortexposure: true, maxbinx: 1, maxbiny: 1, binx: 1, biny: 1, numx: width, numy: height,
    startx: 0, starty: 0, imageready: true,
  };
  const server = createServer((request, response) => {
    const url = new URL(request.url!, 'http://127.0.0.1');
    const op = url.pathname.split('/').at(-1)!;
    if (op === 'imagearray' && request.headers.accept === 'application/imagebytes') {
      response.setHeader('Content-Type', 'application/imagebytes');
      image.writeUInt32LE(Number(url.searchParams.get('ClientTransactionID')), 8);
      response.end(image);
      return;
    }
    response.setHeader('Content-Type', 'application/json');
    if (url.pathname === '/management/v1/configureddevices') {
      response.end(JSON.stringify({ Value: [{ DeviceName: state.name, DeviceType: 'Camera', DeviceNumber: 3 }] }));
    } else if (!url.pathname.startsWith('/api/v1/camera/3/')) {
      response.writeHead(404).end();
    } else if (request.method === 'PUT' && op === 'startexposure') {
      started++;
      request.resume();
      response.end('{}');
    } else {
      response.end(JSON.stringify(op in state ? { Value: state[op] } : { ErrorNumber: 1024 }));
    }
  });
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
  const addr = server.address();
  if (!addr || typeof addr === 'string') throw new Error('No test camera');
  return {
    address: '127.0.0.1:' + addr.port,
    count: () => started,
    close() { server.close(); server.closeAllConnections(); },
  };
}

test('select an Alpaca camera, preview a test frame and save a light', async ({ page, simulator }) => {
  const fixture = await alpaca();
  try {
    await simulator.shutdown();
    await simulator.start('editable');
    await page.goto(simulator.url + '/#/setup');
    await page.getByRole('combobox', { name: 'Rig', exact: true }).selectOption('real');
    await page.getByLabel('Main camera', { exact: true }).check();
    await page.getByLabel('Main camera driver').selectOption('alpaca');
    await page.getByLabel('Main camera address').fill(fixture.address);
    await page.getByRole('button', { name: 'Find', exact: true }).click();
    await page.getByRole('button', { name: /Bench camera/ }).click();
    await expect(page.getByLabel('Main camera number')).toHaveValue('3');
    expect(await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth)).toBeLessThanOrEqual(1);
    await page.getByRole('button', { name: 'Save & connect' }).click();
    await expect(page.getByRole('article', { name: 'Bench camera' })).toContainText('Connected', { timeout: 30_000 });
    await page.getByRole('link', { name: 'Run', exact: true }).click();
    await page.getByRole('button', { name: 'Test frame' }).click();
    await expect(page.getByRole('img', { name: /^Frame / })).toHaveJSProperty('naturalWidth', 320);
    const step = page.getByRole('listitem', { name: 'Step 1' });
    await step.getByLabel('Seconds').fill('0.1');
    await step.getByLabel('Frames').fill('1');
    await page.getByRole('button', { name: 'Start run' }).click();
    await expect(page.locator('.run-now strong')).toHaveText('Run complete');
    expect(fixture.count()).toBe(2);
    await page.getByRole('button', { name: 'Frame history' }).click();
    const saved = page.getByRole('dialog').getByRole('button', { name: /#/ });
    await expect(saved).toHaveCount(1);
    await saved.click();
    await expect(page.getByText(/^Saved #/)).toBeVisible();
  } finally {
    fixture.close();
  }
});

test('hold an Alpaca mount after process loss and a fast reconnect', async ({ simulator, request, page }) => {
  const camera = await alpaca();
  const mount = await telescope();
  const api = simulator.url + '/api/v1';
  const driver = (address: string, number: number) => ({ via: 'alpaca', device: { address, number } });
  const current = async () => {
    const devices: DeviceSummary[] = (await (await request.get(api + '/devices')).json()).data;
    return devices.find(d => d.class === 'mount');
  };
  const phase = async () => (await (await request.get(api + '/recovery')).json()).data.phase;
  const button = (name: string) => page.getByRole('button', { name, exact: true });
  try {
    await simulator.shutdown();
    await writeFile(resolve(simulator.directory, 'setup.json'), JSON.stringify({
      main_camera: { model: 'Bench camera', driver: driver(camera.address, 3) },
      mount: { make: 'other', latitude: 40, longitude: -120, stop_after_minutes: 0,
        connection: { by: 'driver', driver: driver(mount.address, 2) } },
    }));
    await simulator.start('saved');
    await expect.poll(async () => (await current())?.connection.state).toBe('connected');
    expect((await current())?.position_check).toBeUndefined();
    await expect.poll(async () => (await (await request.get(api + '/recovery')).json()).data.checkpoint_at_ms).toBeTruthy();
    await simulator.stop();
    await simulator.start('saved');
    await expect.poll(phase).toBe('blocked');
    const pending = (await current())?.position_check;
    expect(pending?.reason).toBe('restarted');
    const park = await request.post(api + '/devices/mount/commands', { data: { command: 'park' } });
    expect((await park.json()).success).toBe(false);
    // A second kill during review must not replace the original evidence.
    await simulator.stop();
    await simulator.start('saved');
    await expect.poll(phase).toBe('blocked');
    expect((await current())?.position_check?.at_ms).toBe(pending!.at_ms);
    await page.goto(simulator.url + '/#/run');
    const restart = page.getByRole('region', { name: 'Restart' });
    await expect(restart).toContainText('Recovery blocked');
    await restart.getByRole('button', { name: 'Review' }).click();
    await expect(restart).toContainText('Verify position');
    await expect(button('Use current')).toHaveCount(0);
    await page.getByRole('link', { name: 'Verify position', exact: true }).click();
    await expect(page.getByText(/Reported · RA/)).toContainText('4.5000');
    await expect(button('Verify position')).toBeEnabled();
    await button('Verify position').click();
    await expect(page.getByRole('group', { name: 'Verify position' })).toContainText('pier side');
    expect(await page.evaluate(() => document.documentElement.scrollWidth - innerWidth)).toBeLessThanOrEqual(1);
    await button('Confirm position').click();
    await expect.poll(async () => (await current())?.position_check).toBeUndefined();
    expect(await phase()).toBe('blocked');
    expect(mount.writes).toEqual([]);
    await page.getByRole('link', { name: 'Run', exact: true }).click();
    if (!await restart.getByRole('button', { name: 'Recheck' }).count()) {
      await restart.getByRole('button', { name: 'Review' }).click();
    }
    await restart.getByRole('button', { name: 'Recheck' }).click();
    await expect.poll(phase).toMatch(/^(review|verified)$/);
    if (await phase() === 'review') {
      await button('Use current').click();
      await expect.poll(phase).toBe('verified');
    }
    mount.drop();
    await expect.poll(async () => (await current())?.position_check?.reason).toBe('connection_lost');
    await expect.poll(async () => (await current())?.position_check?.readings).toBe(3);
    await expect(page.getByRole('link', { name: 'Verify position' })).toBeVisible();
    expect(mount.writes).toEqual(['connected']);
  } finally {
    await simulator.shutdown();
    mount.close();
    camera.close();
  }
});
