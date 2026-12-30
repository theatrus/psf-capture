import { expect } from '@playwright/test';
import { once } from 'node:events';
import { createServer } from 'node:http';
import { test } from './simulator';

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
