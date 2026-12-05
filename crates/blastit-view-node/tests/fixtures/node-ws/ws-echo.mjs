// The `ws` library's echo, run unchanged on the Node view's upgrade facade (ADR-0018
// point 8). Its counters are read over HTTP on the same view, so a leg can tell what
// the app received. The plain routes are the view's own: the legs read them too.
import { WebSocketServer } from 'ws';

const wss = new WebSocketServer({ noServer: true });
const received = [];
const closes = [];

export function upgrade(req, socket, head) {
  wss.handleUpgrade(req, socket, head, (ws) => {
    ws.on('message', (data, isBinary) => {
      if (!isBinary && data.toString() === 'terminate') {
        // The app ends its own accepted socket: the client is closed 1011.
        ws.terminate();
        return;
      }
      received.push(isBinary ? 'binary' : 'text');
      if (!isBinary && data.toString() === 'burn') {
        // CPU per message, for the flood leg: 20 ms of this view's event loop.
        const until = Date.now() + 20;
        while (Date.now() < until);
      }
      ws.send(data, { binary: isBinary });
    });
    ws.on('close', (code) => closes.push(code));
  });
}

export default {
  fetch(req) {
    const { pathname } = new URL(req.url, 'http://fixture.invalid');
    if (pathname === '/received') return Response.json(received);
    if (pathname === '/closes') return Response.json(closes);
    if (pathname === '/pid') return new Response(String(process.pid));
    return new Response('ok', { headers: { 'content-type': 'text/plain' } });
  },
};
