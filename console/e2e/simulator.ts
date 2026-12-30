import { expect, test as base } from '@playwright/test';
import { execFile, spawn, type ChildProcess } from 'node:child_process';
import { once } from 'node:events';
import { promisify } from 'node:util';
import { mkdtemp, rm, writeFile } from 'node:fs/promises';
import { createServer } from 'node:net';
import { tmpdir } from 'node:os';
import { resolve } from 'node:path';

type Simulator = { url: string; directory: string; start(mode?: 'editable' | 'saved' | 'polar' | 'survey' | 'home' | 'moving' | 'moving-restart'): Promise<void>; shutdown(): Promise<void>; stop(): Promise<void> };

export async function port() {
  const server = createServer();
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
  const address = server.address();
  server.close();
  await once(server, 'close');
  if (!address || typeof address === 'string') throw new Error('Missing port');
  return address.port;
}

export function captureExecutable() {
  const exe = process.platform === 'win32' ? 'psf-capture.exe' : 'psf-capture';
  const target = process.env.CARGO_TARGET_DIR ? resolve('..', process.env.CARGO_TARGET_DIR) : resolve('../target');
  return resolve(target, 'debug', exe);
}

export const test = base.extend<{ simulator: Simulator }>({
  simulator: async ({ request }, runTest, info) => {
    const address = '127.0.0.1:' + await port();
    const url = 'http://' + address;
    const data = await mkdtemp(resolve(tmpdir(), 'psf-browser-'));
    const log: Buffer[] = [];
    const quit = resolve(data, 'shutdown');
    let child: ChildProcess | undefined;
    const alive = () => child && child.exitCode === null && child.signalCode === null;
    const simulator = {
      url,
      directory: data,
      async start(mode?: 'editable' | 'saved' | 'polar' | 'survey' | 'home' | 'moving' | 'moving-restart') {
        if (alive()) throw new Error('Simulator already running');
        if (mode === 'editable') await writeFile(resolve(data, 'setup.json'), JSON.stringify({ simulate: true }));
        const catalogs = mode === 'polar' || mode === 'survey' || mode === 'moving' || mode === 'moving-restart' ? resolve(data, 'sky') : data;
        const longitude = (180 - (Date.now() % 86_400_000) / 240_000 + 360) % 360 - 180;
        const survey = mode === 'survey' || mode === 'home' ?
          ['--regain-mount', mode === 'survey' ? '10micron' : 'ioptron', '--mount-simulate', '--site=40,' + longitude] : [];
        if (catalogs !== data && mode !== 'moving-restart') {
          // Synthetic star fields. No installed catalog or real equipment.
          const sky = process.env.PSF_TEST_POLAR_SKY;
          const args = sky ? [catalogs] : ['run', '--locked', '-p', 'psf-capture', '--example', 'polar_sky', '--', catalogs];
          if (mode === 'survey') args.push('--survey');
          if (mode === 'moving') args.push('--moving');
          await promisify(execFile)(sky || 'cargo', args, { cwd: resolve('..'), windowsHide: true });
        }
        child = spawn(captureExecutable(), [
          // Keep this independent of any installed star catalogue.
          'run', ...(mode === 'editable' || mode === 'saved' ? [] : ['--simulate']), ...survey, '--listen', address, '--quit-file', quit, '--data-dir', mode === 'moving' || mode === 'moving-restart' ? catalogs : data, '--catalogs', catalogs,
        ], { stdio: ['ignore', 'pipe', 'pipe'], windowsHide: true });
        child.stdout?.on('data', (chunk: Buffer) => log.push(chunk));
        child.stderr?.on('data', (chunk: Buffer) => log.push(chunk));
        await once(child, 'spawn');
        await expect.poll(async () => {
          if (!alive()) throw new Error(Buffer.concat(log).toString());
          try {
            const response = await request.get(url + '/api/v1/devices', { timeout: 1500 });
            return response.ok() && alive();
          } catch {
            return false;
          }
        }).toBeTruthy();
      },
      // Fixture configuration is a clean setup change. Restart tests
      // use stop() below to keep exercising a real process loss.
      async shutdown() {
        if (!child || !alive()) return;
        const exited = once(child, 'exit');
        await writeFile(quit, '');
        const [code] = await exited;
        expect(code).toBe(0);
      },
      async stop() {
        if (!child || !alive()) return;
        const exited = once(child, 'exit');
        child.kill('SIGKILL');
        await exited;
      },
    };
    try {
      await simulator.start();
      await runTest(simulator);
    } finally {
      await simulator.stop();
      if (info.status !== info.expectedStatus) {
        await info.attach('daemon.log', { body: Buffer.concat(log), contentType: 'text/plain' });
      }
      await rm(data, { recursive: true, force: true, maxRetries: 5 });
    }
  },
});
