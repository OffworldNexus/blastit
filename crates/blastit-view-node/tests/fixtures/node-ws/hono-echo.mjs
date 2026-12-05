// The `@hono/node-ws` echo over Hono (ADR-0018 point 8): the same counters as ws-echo.mjs,
// read over HTTP on the same view. The upgrade export hands the socket to the server
// that `injectWebSocket` attached the route to.
import { createServer } from 'node:http';
import { Hono } from 'hono';
import { createNodeWebSocket } from '@hono/node-ws';

const app = new Hono();
const received = [];
const closes = [];
// Never listens: the facade emits each upgrade into it, and it routes the upgrade.
const server = createServer();
const { injectWebSocket, upgradeWebSocket } = createNodeWebSocket({ app });

app.get(
  '/echo',
  upgradeWebSocket(() => ({
    onMessage(event, ws) {
      received.push(typeof event.data === 'string' ? 'text' : 'binary');
      ws.send(event.data);
    },
    onClose(event) {
      closes.push(event.code);
    },
  })),
);
injectWebSocket(server);

app.get('/received', (c) => c.json(received));
app.get('/closes', (c) => c.json(closes));
app.get('/pid', (c) => c.text(String(process.pid)));

export function upgrade(req, socket, head) {
  server.emit('upgrade', req, socket, head);
}

export default app;
