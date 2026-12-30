import { expect } from '@playwright/test';
import { once } from 'node:events';
import { readFile, readdir } from 'node:fs/promises';
import { createServer, type Socket } from 'node:net';
import { resolve } from 'node:path';
import { deflateSync } from 'node:zlib';
import { test } from './simulator';

// Feed the simulator's Seiza-written light back through the network bridge.
// No catalog, USB device, or real INDI server is involved.
async function server(fits: Buffer) {
  const clients = new Set<Socket>();
  let lights = 0;
  const name = "device='Bench &amp; Co'";
  const compressed = deflateSync(fits).toString('base64');
  const listener = createServer((socket) => {
    clients.add(socket);
    socket.on('close', () => clients.delete(socket));
    let incoming = '';
    socket.on('data', (data) => {
      incoming += data.toString();
      const messages = incoming.split('\n');
      incoming = messages.pop()!;
      for (const message of messages) {
        if (message.startsWith('<getProperties')) {
          socket.write(`
            <defSwitchVector ${name} name='CONNECTION' state='Ok' perm='rw'><defSwitch name='CONNECT'>On</defSwitch></defSwitchVector>
            <defNumberVector ${name} name='CCD_INFO' perm='ro'><defNumber name='CCD_MAX_X'>800</defNumber><defNumber name='CCD_MAX_Y'>600</defNumber></defNumberVector>
            <defNumberVector ${name} name='CCD_EXPOSURE' perm='rw' state='Idle'><defNumber name='CCD_EXPOSURE_VALUE' min='0.1' max='300'>0</defNumber></defNumberVector>
            <defBLOBVector ${name} name='CCD1' perm='ro'><defBLOB name='CCD1'/></defBLOBVector>
          `);
        } else if (message.startsWith('<newNumberVector') && message.includes('CCD_EXPOSURE')) {
          lights++;
          socket.write(`
            <setNumberVector ${name} name='CCD_EXPOSURE' state='Busy'><oneNumber name='CCD_EXPOSURE_VALUE'>0.2</oneNumber></setNumberVector>
            <setNumberVector ${name} name='CCD_EXPOSURE' state='Ok'><oneNumber name='CCD_EXPOSURE_VALUE'>0</oneNumber></setNumberVector>
            <setBLOBVector ${name} name='CCD1' state='Ok'><oneBLOB name='CCD1' size='${fits.length}' format='.fits.z'>${compressed}</oneBLOB></setBLOBVector>
          `);
        }
      }
    });
  });
  listener.listen(0, '127.0.0.1');
  await once(listener, 'listening');
  const address = listener.address();
  if (!address || typeof address === 'string') throw new Error('Missing server');
  return {
    address: '127.0.0.1:' + address.port,
    count: () => lights,
    close() { listener.close(); for (const socket of clients) socket.destroy(); },
  };
}

test('select an INDI camera and preview a compressed FITS light in Run', async ({ page, request, simulator }) => {
  const shot = await request.post(simulator.url + '/api/v1/devices/main-camera/commands', {
    data: { command: 'expose', seconds: 0.2, save: true },
  });
  expect((await shot.json()).success).toBe(true);
  // The prior camera only provided the fixture. Finish its session before changing drivers.
  await simulator.shutdown();
  const file = (await readdir(simulator.directory, { recursive: true })).find((path) => path.endsWith('.fits'));
  if (!file) throw new Error('Missing test light');
  const fixture = await server(await readFile(resolve(simulator.directory, file)));
  try {
    await simulator.start('editable');
    await page.goto(simulator.url + '/#/setup');
    await page.getByRole('combobox', { name: 'Rig', exact: true }).selectOption('real');
    await page.getByLabel('Main camera', { exact: true }).check();
    await page.getByLabel('Main camera driver').selectOption('indi');
    await expect(page.getByRole('button', { name: 'Find', exact: true })).toBeDisabled();
    await page.getByLabel('Main camera address').fill(fixture.address);
    await page.getByRole('button', { name: 'Find', exact: true }).click();
    await page.getByRole('button', { name: /Bench & Co/ }).click();
    await expect(page.getByLabel('Main camera device')).toHaveValue('Bench & Co');
    expect(await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth)).toBeLessThanOrEqual(1);
    await page.getByRole('button', { name: 'Save & connect' }).click();
    await expect(page.getByRole('article', { name: 'Bench & Co' })).toContainText('Connected', { timeout: 30_000 });
    await page.getByRole('link', { name: 'Run', exact: true }).click();
    const step = page.getByRole('listitem', { name: 'Step 1' });
    await step.getByLabel('Seconds').fill('0.2');
    await step.getByLabel('Frames').fill('1');
    await page.getByRole('button', { name: 'Start run' }).click();
    await expect(page.locator('.run-now strong')).toHaveText('Run complete');
    await expect(page.getByRole('img', { name: /^Frame / })).toHaveJSProperty('naturalWidth', 800);
    expect(fixture.count()).toBe(1);
    await page.getByRole('button', { name: 'Frame history' }).click();
    const saved = page.getByRole('dialog').getByRole('button', { name: /#/ });
    await expect(saved).toHaveCount(2);
    await saved.first().click();
    await expect(page.getByText(/^Saved #/)).toBeVisible();
  } finally {
    fixture.close();
  }
});
