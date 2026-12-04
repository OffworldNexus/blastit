// SPIKE (ADR-0018 S0), not shipped: the `ws` library, unchanged, behind the
// bootstrap's `upgrade(req, socket, head)` facade.
import { WebSocketServer } from 'ws';

const wss = new WebSocketServer({ noServer: true });

export function handler(req, res) {
  res.writeHead(200, { 'content-type': 'text/plain' });
  res.end('hello from ws fixture');
}

export function upgrade(req, socket, head) {
  if (req.url !== '/ws') {
    socket.end('HTTP/1.1 404 Not Found\r\nConnection: close\r\n\r\n');
    return;
  }
  wss.handleUpgrade(req, socket, head, (ws) => {
    ws.on('message', (data, isBinary) => ws.send(data, { binary: isBinary }));
  });
}
