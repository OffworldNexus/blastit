//! The websocket app the `SIGTERM` legs open a socket on. It accepts every upgrade and
//! never speaks, so the only frame a client receives is the drain's close.

/// An upgrade handler that accepts and never sends: the drain's close is the only
/// frame the client sees.
pub const SILENT: &str = r#"import { WebSocketServer } from "ws";

const wss = new WebSocketServer({ noServer: true });

export function upgrade(req, socket, head) {
  wss.handleUpgrade(req, socket, head, () => {});
}

export default function handler(req, res) {
  res.end("alive");
}
"#;
