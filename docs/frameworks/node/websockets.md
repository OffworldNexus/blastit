# Websockets

Every Node view takes websockets. Export an `upgrade` function next to your handler. Nothing is declared in the `Blastfile`.

## Add an `upgrade` export

With `ws`, run `npm install ws` once. Then add these lines to `handler.mjs`, keeping the `export default` object above them:

```js title="handler.mjs"
import { WebSocketServer } from "ws";

const wss = new WebSocketServer({ noServer: true });

export function upgrade(req, socket, head) {
  wss.handleUpgrade(req, socket, head, (ws) =>
    ws.on("message", (data, bin) => ws.send(data, { binary: bin })),
  );
}
```

For Hono, run `npm install @hono/node-ws` once. Use these lines instead of the `ws` ones. `app` is your Hono app, and its WebSocket routes come from `upgradeWebSocket`:

```js title="handler.mjs"
import { createServer } from "node:http";
import { createNodeWebSocket } from "@hono/node-ws";

const server = createServer();
const { injectWebSocket, upgradeWebSocket } = createNodeWebSocket({ app });
injectWebSocket(server);

export function upgrade(req, socket, head) {
  server.emit("upgrade", req, socket, head);
}
```

## Which routes answer what

| Route | Answer |
|---|---|
| Node view with an `upgrade` export | The socket opens |
| Node view with no `upgrade` export | `403` |
| Python (WSGI) or PHP view | `501` |
| Static file, or a path no view matches | `404` |

No `permessage-deflate` is negotiated, so compression is off.

## Heartbeats

`ws.ping()` heartbeats work with nothing to configure, as long as they run more often than `BLASTIT_KEEPALIVE_TIMEOUT`. That defaults to 75 seconds, and `ws`'s usual 30-second interval is well inside it.

```mermaid
sequenceDiagram
    participant app as your handler
    participant http as http
    participant peer as client
    app->>http: ws.ping()
    http->>peer: ping
    peer->>http: pong, answering the outstanding ping
    http->>app: pong event
    Note over app,peer: missed pong, then ws.terminate(), then close 1001
```

- The client's pong arrives as your socket's `pong` event.
- Blastit answers the client's own pings. They never reach your handler.
- When a client stops answering, call `ws.terminate()`. The client receives close `1001` (going away).

!!! warning "Pings alone do not keep a socket open"

    Only a client message and a pong that answers your ping reset the idle clock. A client close frame ends the socket. A ping your server sends to a dead peer does not reset it. Ping more often than `BLASTIT_KEEPALIVE_TIMEOUT`, and call `ws.terminate()` on a missed pong.

A client can answer an empty ping without reading it. To prove that a client read the ping, send random bytes: `ws.ping(randomBytes(8))`. A ping carries at most 125 bytes. Browsers answer pings by themselves.

## Shutdown

On Ctrl-C or `SIGTERM`, `blastit` closes every open websocket with code `1001`. Your `close` handler receives `1001`. `blastit` waits up to `BLASTIT_GRACEFUL_TIMEOUT` (25 seconds by default) for those closes, then stops.

After a `1001`, the server waits at most 5 seconds for the client's close frame, then shuts the TCP connection.

## Limits on floods and slow clients

| Limit | What happens |
|---|---|
| Four messages of one socket inside the view at once (`WS_VIEW_INFLIGHT`) | The rest wait in the socket, and other requests still answer. This holds whatever `BLASTIT_FAIR_QUEUING` is set to. |
| 256 messages waiting for admission (`WS_INBOUND_MESSAGES`) | Further messages wait in `http`. A backlog of 256 closes the socket `1013`. |
| A view that stops reading the frames the scheduler sends it | Its backlog is capped at about 4 MiB. When the cap overflows, the view is retired. |
| `BLASTIT_FAIR_QUEUING=on`, the flow has spent its debt cap, and another request or message waits | The socket closes `1013`. |

Close codes at a glance:

| Code | Sent when |
|---|---|
| `1001` | `ws.terminate()`, the idle timeout, or shutdown |
| `1009` | An inbound message does not fit `BLASTIT_FRAME_MAX` (1 MiB by default) |
| `1011` | The socket is destroyed with an error, or blastit faults the stream |
| `1013` | The debt cap, or a backlog of 256 messages |

## Where next

- [The Blastfile for Node](blastfile.md): the handler contract and the boot probe.
- [blastit dev and hot reload](dev.md): Vite inside the view, and what a save reloads.
- [Production](production.md): the prebuilt handler that `blastit` serves.
- [Security rules](security.md): what the view can and cannot reach.
- [Troubleshooting](troubleshooting.md): each refusal and its fix.
