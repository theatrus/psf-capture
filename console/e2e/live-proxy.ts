import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { createServer, request, type IncomingMessage, type ServerResponse } from 'node:http';
import { connect } from 'node:net';
import { captureExecutable, port } from './simulator';

type Guard = number | ((path: string, req: IncomingMessage, res: ServerResponse) => Promise<void>);

/** Mirror the documented same-origin reverse proxy, including a URL prefix. */
export async function serveLive(guard: Guard, prefix = '') {
  const listen = await port();
  const host = '127.0.0.1';
  const server = createServer(async (req, res) => {
    const path = req.url!.slice(prefix.length);
    const target = path.startsWith('/capture/') ? listen : guard;
    if (typeof target === 'number') {
      const relay = request({ host, port: target, path, method: req.method, headers: req.headers }, answer => {
        res.writeHead(answer.statusCode!, answer.headers);
        answer.pipe(res);
        res.on('close', () => answer.destroy());
        answer.on('error', () => res.destroy());
      });
      relay.on('error', () => res.destroy());
      req.pipe(relay);
      return;
    }
    await target(path, req, res);
  });
  server.on('upgrade', (req, rig, head) => {
    const relay = connect(listen, host, () => {
      relay.write('GET ' + req.url!.slice(prefix.length) + ' HTTP/1.1\r\n');
      for (let i = 0; i < req.rawHeaders.length; i += 2) {
        relay.write(req.rawHeaders[i] + ': ' + req.rawHeaders[i + 1] + '\r\n');
      }
      relay.write('\r\n');
      relay.write(head);
      relay.pipe(rig).pipe(relay);
    });
    relay.on('error', () => rig.destroy());
    rig.on('error', () => relay.destroy());
    relay.on('close', () => rig.destroy());
    rig.on('close', () => relay.destroy());
  });
  server.listen(0, host);
  await once(server, 'listening');
  const bound = server.address();
  if (!bound || typeof bound === 'string') throw new Error('Guard port');
  const origin = 'http://' + host + ':' + bound.port;
  const address = origin + prefix;
  const child = spawn(captureExecutable(), [
    'live-relay', '--guard', address, '--public-url', address, '--listen', host + ':' + listen,
  ], { windowsHide: true, stdio: 'inherit' });
  await once(child, 'spawn');
  return {
    origin, address,
    async close() {
      if (child.exitCode === null && child.signalCode === null) {
        const ended = once(child, 'exit');
        child.kill('SIGKILL');
        await ended;
      }
      server.closeAllConnections();
      server.close();
    },
  };
}
