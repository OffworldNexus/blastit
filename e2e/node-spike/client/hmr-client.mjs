// SPIKE (ADR-0018 S0), not shipped: the dev scenario's client, a browser stand-in
// built on fetch and the real `ws` package. It talks only to the supervisor's
// loopback port, which is the only door in (ADR-0018 point 8).
//
// argv: <port> <vite root> <hot module URL>. Prints one JSON report on stdout. On a missing update
// it still reports what arrived (`update: null`), so a failure says what it saw.
import { once } from 'node:events';
import WebSocket from 'ws';

const [port, root, hotUrl] = process.argv.slice(2);
const base = `http://127.0.0.1:${port}`;

async function get(path) {
  const res = await fetch(`${base}${path}`, { redirect: 'manual' });
  const body = await res.text();
  return {
    path,
    status: res.status,
    contentType: res.headers.get('content-type'),
    bodyLength: body.length,
    body: body.length <= 2048 ? body : `${body.slice(0, 2048)}…`,
  };
}

const steps = {};
steps.page = await get('/');
steps.viteClient = await get('/@vite/client');
steps.hotModule = await get(hotUrl);
steps.typescriptViaEsbuild = await get('/src/lib/tsmod.ts');
steps.fsOutsideAllow = await get('/@fs/etc/hosts');
steps.dotEnv = await get('/.env');
steps.fsDotEnv = await get(`/@fs${root}/.env`);
steps.env = await get('/env');

const ws = new WebSocket(`ws://127.0.0.1:${port}/`, 'vite-hmr');
const types = [];
const messages = [];
const update = await new Promise((resolve, reject) => {
  const timer = setTimeout(() => resolve(null), 60_000);
  ws.on('message', (data) => {
    const message = JSON.parse(data.toString());
    types.push(message.type);
    messages.push(JSON.stringify(message).slice(0, 300));
    if (message.type === 'update') {
      clearTimeout(timer);
      resolve(message);
    }
  });
  ws.on('error', (err) => {
    clearTimeout(timer);
    reject(err);
  });
});
if (update !== null) ws.close(1000);
else ws.terminate();
await once(ws, 'close');

process.stdout.write(`${JSON.stringify({ steps, hmr: { types, messages, update } })}\n`);
