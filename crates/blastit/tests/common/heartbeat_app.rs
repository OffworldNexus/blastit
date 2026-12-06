//! The `ws` heartbeat app the websocket heartbeat legs serve, shared by the dev legs
//! (`e2e_node_ws/heartbeat.rs`) and the production legs (`e2e_prod_refusals.rs`), so
//! both boot the same bytes.

/// The `ws` heartbeat, at a 250 ms interval. A ping over 125 bytes is the one
/// request that makes the app throw.
pub const HEARTBEAT: &str = r#"import { WebSocketServer } from "ws";

const INTERVAL_MS = 250;
const wss = new WebSocketServer({ noServer: true });

wss.on("connection", (ws) => {
  ws.isAlive = true;
  ws.on("pong", () => {
    ws.isAlive = true;
  });
  ws.on("message", (data, binary) => {
    if (data.toString() === "boom") ws.ping(Buffer.alloc(200));
    else ws.send(data, { binary });
  });
  const beat = setInterval(() => {
    if (!ws.isAlive) {
      ws.terminate();
      return;
    }
    ws.isAlive = false;
    ws.ping();
  }, INTERVAL_MS);
  ws.on("close", () => clearInterval(beat));
});

export function upgrade(req, socket, head) {
  wss.handleUpgrade(req, socket, head, (ws) => wss.emit("connection", ws, req));
}

export default function handler(req, res) {
  res.end("alive");
}
"#;

/// The app's entry, served on every path, with its `upgrade` export.
pub const BLASTFILE: &str =
    "app \"heartbeat\"\n\nentrypoint node \"heartbeat.mjs\"\n\nview site \"/*\" {}\n";
