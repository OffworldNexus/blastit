// The websocket app of the cost suite (ADR-0018 point 7, #220): `ws` echoes each
// message after spinning 10 ms of CPU on it, so the COST before each WS_SEND must carry
// that spin. Installed beside the locked `ws` fixture, so `ws` resolves from there.
// Two routes refuse before accept, for the wire cases: `/throw` fails the handler,
// `/hang` neither accepts nor refuses (the case cancels it).
import { createRequire } from 'node:module';
import { WebSocketServer } from 'ws';

const require = createRequire(import.meta.url);
const shimPath = process.argv.find((arg) => arg.startsWith('--shim='))?.slice('--shim='.length);
const shim = require(shimPath);

function spin(ms) {
  const start = shim.threadCpuNs();
  while (shim.threadCpuNs() - start < ms * 1e6);
  return shim.threadCpuNs() - start;
}

const wss = new WebSocketServer({ noServer: true });

export function upgrade(req, socket, head) {
  if (req.url === '/throw') throw new Error('boom before accept');
  if (req.url === '/hang') return;
  wss.handleUpgrade(req, socket, head, (ws) => {
    ws.on('message', (data, isBinary) => {
      spin(10);
      ws.send(data, { binary: isBinary });
    });
  });
}

export default {
  fetch: () => new Response('plain', { headers: { 'content-type': 'text/plain' } }),
};
