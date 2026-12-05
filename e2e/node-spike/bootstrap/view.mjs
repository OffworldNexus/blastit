// SPIKE (ADR-0018 S0), not shipped: the view bootstrap, the one module a
// Blastit-spawned `node` runs (ADR-0018 points 1, 2, 3 and 8).
//
// It reads view.chan through `net.Socket({ fd })`, hands the bytes to the
// sans-IO shim, and builds `IncomingMessage`/`ServerResponse` facades (or a
// fetch Request/Response bridge) over each stream. A websocket upgrade gets a
// Duplex that re-frames to RFC 6455 for `ws`, which runs unchanged. The CPU
// accounting (`async_hooks`, `COST` per send) is pass 2, so every stream runs
// in `AsyncLocalStorage.run(flow)` and nothing else is measured here.
//
// Run as: node --disable-proto=delete view.mjs --view-fd=10 --shim=<.node>
//         --entry=<module> (the flags come from the spawn, never the environment)

import net from 'node:net';
import path from 'node:path';
import { EventEmitter, once } from 'node:events';
import { AsyncLocalStorage, createHook, executionAsyncResource } from 'node:async_hooks';
import fs from 'node:fs';
import { Duplex, Readable, Writable } from 'node:stream';
import { randomBytes } from 'node:crypto';
import { createRequire } from 'node:module';
import { pathToFileURL } from 'node:url';

const flags = Object.fromEntries(
  process.argv.slice(2).map((arg) => {
    const match = /^--([a-z-]+)=(.*)$/.exec(arg);
    if (match === null) throw new Error(`blastit view: bad argument ${arg}`);
    return [match[1], match[2]];
  }),
);

const require = createRequire(import.meta.url);
const shim = require(flags.shim);
const {
  Codec, encodeReady, encodeRespHead, encodeRespBody, encodeRespEnd, encodeDone,
  encodeWsAccept, encodeWsSend, wsParse, wsEncode, encodeCost, threadCpuNs, threadCpuNsF64,
} = shim;

const INITIAL_WINDOW = 1024 * 1024; // ADR-0018 point 2: the frame's INITIAL_WINDOW
const CHUNK = 256 * 1024; // response body per frame, well under the 1 MiB ceiling
const KIND_TEXT = 0;
const KIND_BYTES = 1;
const KIND_CLOSE = 2;
// Hop-by-hop and framing headers a fetch Request must not carry from the facade.
const DROPPED = new Set(['connection', 'keep-alive', 'transfer-encoding', 'upgrade', 'host', 'content-length', 'te', 'trailer', 'proxy-connection']);

const als = new AsyncLocalStorage();
// SPIKE only: the propagation fixture reads the flow store through this symbol.
globalThis[Symbol.for('blastit.spike.als')] = als;
// SPIKE only: the attribution fixture's truth, the same thread clock as the hook.
globalThis[Symbol.for('blastit.spike.cpu')] = () => Number(threadCpuNs());
const streams = new Map(); // stream id -> { flow, req, res, ws }
// Every flow that has not closed: its unreported CPU is open pending (books closure).
const openFlows = new Set();
function newFlow(id) {
  const flow = { id, pending: 0, closed: false };
  openFlows.add(flow);
  return flow;
}

// ADR-0018 point 7 (SPIKE, not shipped). `on`: an async_hooks hook stores the
// current flow on each resource at init and switches the current flow at before
// and after, marking thread CPU at every switch. `als`: the same switch, with the
// flow read from als.getStore() instead (no init hook: the lighter variant).
// `off`: no hook and no COST frames. AsyncLocalStorage.run(flow) stays in every
// mode, so the baseline differs from `on` only by the hook and the COST frames.
// `noclock` (an experiment, not a mode of point 7): the full hook and COST frames,
// with threadCpuNs never read, so the gap to `on` is the clock syscalls alone.
// `wallclock` (an experiment, not CPU): the same hook, marking performance.now()
// (CLOCK_MONOTONIC through the vDSO, no syscall) instead of threadCpuNs(). It charges
// wall time spent inside callbacks, so it is a lighter variant to measure, not point 7.
const accounting = flags.accounting ?? 'off';
if (!['on', 'als', 'off', 'noclock', 'wallclock', 'coalesce', 'coalesce-f64'].includes(accounting)) throw new Error(`blastit view: bad --accounting ${accounting}`);
const nowNs = () => {
  if (accounting === 'wallclock') return performance.now() * 1e6;
  if (accounting === 'coalesce-f64') return threadCpuNsF64();
  return Number(threadCpuNs());
};
// `coalesce` and `coalesce-f64` (experiments, not point 7): the thread clock is read
// only when the owner of the running slice changes, and at each send and close.
const lazyAccounting = accounting === 'coalesce' || accounting === 'coalesce-f64';
const FLOW = Symbol('blastit.flow');
const acc = {
  current: null, // the flow whose callback is running, null for unowned
  stack: [],
  last: nowNs(),
  unowned: 0,
  hookCalls: 0,
  initCalls: 0,
  beforeCalls: 0,
  afterCalls: 0,
  clockReads: 0,
  charged: 0,
  costFrames: 0,
};

// Charges the thread CPU since the last mark to the current flow (or to unowned).
function mark() {
  if (accounting === 'noclock') return;
  const now = nowNs();
  const delta = now - acc.last;
  acc.last = now;
  acc.clockReads += 1;
  // CPU after a flow has closed is its cleanup, which ADR-0018 point 7 keeps unowned.
  if (acc.current !== null && !acc.current.closed) acc.current.pending += delta;
  else acc.unowned += delta;
}

function init(_asyncId, _type, _triggerId, resource) {
  acc.hookCalls += 1;
  acc.initCalls += 1;
  resource[FLOW] = als.getStore() ?? null;
}

function before() {
  acc.hookCalls += 1;
  acc.beforeCalls += 1;
  mark();
  const flow = accounting === 'als' ? (als.getStore() ?? null) : (executionAsyncResource()[FLOW] ?? null);
  acc.stack.push(acc.current);
  acc.current = flow;
}

function after() {
  acc.hookCalls += 1;
  acc.afterCalls += 1;
  mark();
  acc.current = acc.stack.pop() ?? null;
}

// `coalesce`: a callback whose flow is the owner of the running slice costs no clock
// read. The CPU between callbacks is charged to the last owner (the accuracy cost).
// Nesting is approximated: the inner owner stays current until the next change.
function beforeLazy() {
  acc.hookCalls += 1;
  acc.beforeCalls += 1;
  const flow = executionAsyncResource()[FLOW] ?? null;
  if (flow !== acc.current) {
    mark();
    acc.current = flow;
  }
}

function afterLazy() {
  acc.hookCalls += 1;
  acc.afterCalls += 1;
}

if (['on', 'noclock', 'wallclock'].includes(accounting)) createHook({ init, before, after }).enable();
if (lazyAccounting) createHook({ init, before: beforeLazy, after: afterLazy }).enable();
else if (accounting === 'als') createHook({ before, after }).enable();

// Every send by a flow is preceded by COST: its CPU since its previous send, which
// resets it (ADR-0018 point 7(2)). `off` writes the frame alone.
function emit(flow, frame) {
  if (accounting !== 'off' && flow) {
    mark();
    const cost = flow.pending;
    flow.pending = 0;
    acc.charged += cost;
    acc.costFrames += 1;
    sock.write(encodeCost(flow.id, BigInt(Math.round(cost))));
  }
  sock.write(frame);
}

// The close of a flow (its DONE): its COST goes first, so nothing it spent is
// left pending, and the CPU that runs after the close is unowned.
function closeFlow(flow, frame) {
  emit(flow, frame);
  if (flow) {
    flow.closed = true;
    openFlows.delete(flow);
  }
}

// One JSON line on stdout: the driver and run.py read these to compare the
// hook's charges with the thread's own CPU.
function stats(phase) {
  mark();
  let openPending = 0;
  for (const flow of openFlows) openPending += flow.pending;
  return {
    phase,
    accounting,
    main_thread_ns: Number(threadCpuNs()),
    charged_ns: acc.charged,
    unowned_ns: acc.unowned,
    open_pending_ns: openPending,
    hook_calls: acc.hookCalls,
    init_calls: acc.initCalls,
    before_calls: acc.beforeCalls,
    after_calls: acc.afterCalls,
    clock_reads: acc.clockReads,
    cost_frames: acc.costFrames,
  };
}

function fatal(message) {
  process.stderr.write(`blastit view: ${message}\n`);
  process.exit(1);
}

// The entry is imported before READY, so startup code runs first (ADR-0018 §8).
// `--mode=vite` (ADR-0018 point 6): Vite's dev server runs in this process, in
// middleware mode. Its HMR socket is an emitter this file's `upgrade` feeds, and
// the dev-report descriptor carries the hot-file changes the supervisor writes.
async function startVite(root, reportFd) {
  // SvelteKit finds `svelte.config.js` and `src/app.html` relative to the working
  // directory, and the view's is its private scratch directory (ADR-0018 §2.2), so
  // dev enters the project first. Recorded as a finding in out/notes-pass2.md.
  process.chdir(root);
  const { createServer } = await import(
    pathToFileURL(path.join(root, 'node_modules', 'vite', 'dist', 'node', 'index.js')).href
  );
  const hmr = new EventEmitter();
  const dev = await createServer({
    root,
    appType: 'custom',
    logLevel: 'warn',
    server: {
      middlewareMode: true,
      hmr: { server: hmr },
      fs: { strict: true, deny: ['.env', '.env.*', '*.{crt,pem,key}'] },
      watch: null,
    },
  });
  const report = new net.Socket({ fd: Number(reportFd), readable: true, writable: false });
  let pending = '';
  report.on('data', (chunk) => {
    pending += chunk.toString('utf8');
    let end = pending.indexOf('\n');
    while (end >= 0) {
      const line = pending.slice(0, end);
      pending = pending.slice(end + 1);
      const change = /^change (.+)$/.exec(line);
      if (change !== null) dev.watcher.emit('change', change[1]);
      end = pending.indexOf('\n');
    }
  });
  // The pass-3 app: `/ws` is a ws echo beside Vite's HMR socket, and the project's
  // `/db` route uses a pool that is connected before the first request.
  const wsModule = await import(pathToFileURL(path.join(root, 'node_modules', 'ws', 'wrapper.mjs')).href);
  const wss = new wsModule.WebSocketServer({ noServer: true });
  await dev.ssrLoadModule('/src/lib/db.js');
  return {
    handler: (req, res) => dev.middlewares(req, res, () => {
      res.statusCode = 404;
      res.end('not found');
    }),
    upgrade: (req, socket, head) => {
      if (req.url === '/ws') {
        wss.handleUpgrade(req, socket, head, (ws) => {
          ws.on('message', (data, isBinary) => ws.send(data, { binary: isBinary }));
        });
        return;
      }
      hmr.emit('upgrade', req, socket, head);
    },
  };
}

let handler;
let upgrade = null;
let fetchStyle = false;
if (flags.mode === 'vite') {
  ({ handler, upgrade } = await startVite(flags['vite-root'], flags['dev-report-fd']));
} else {
  const entry = await import(pathToFileURL(flags.entry).href);
  handler = entry.handler ?? entry.default; // `handler` wins over `default`
  upgrade = typeof entry.upgrade === 'function' ? entry.upgrade : null;
  fetchStyle = handler !== null && typeof handler === 'object' && typeof handler.fetch === 'function';
  if (!fetchStyle && typeof handler !== 'function') {
    fatal(`the entry exports ${Object.keys(entry).join(', ') || 'nothing'}; need handler(req, res), default, or an object with fetch`);
  }
}

const sock = new net.Socket({ fd: Number(flags['view-fd']), readable: true, writable: true });
const codec = new Codec();

sock.on('data', (chunk) => {
  codec.feed(chunk);
  let frames;
  try {
    frames = codec.drain();
  } catch (err) {
    fatal(`view.chan: ${err.message}`);
  }
  for (const frame of frames) dispatch(frame);
});
// The end of the channel is the supervisor closing it: write the final stats
// (the driver reads the last line) and leave.
function finish() {
  fs.writeSync(1, `${JSON.stringify(stats('end'))}\n`);
  process.exit(0);
}
sock.on('error', finish);
sock.on('end', finish);
sock.write(encodeReady());
fs.writeSync(1, `${JSON.stringify(stats('ready'))}\n`);

// Delivering a frame is work for its stream (ADR-0018 point 7(1): the frames of a
// stream are delivered inside its flow). The socket that carries view.chan was
// created at startup, so its data callback has no flow of its own; the delivery is
// bracketed here instead, and the parse-and-dispatch CPU is charged to the stream.
function enterFlow(flow) {
  if (lazyAccounting) {
    if (acc.current !== flow) {
      mark();
      acc.current = flow;
    }
    return;
  }
  if (accounting === 'off') return;
  mark();
  acc.stack.push(acc.current);
  acc.current = flow;
}

function leaveFlow() {
  if (lazyAccounting) return; // the owner stays until the next change (coalescing)
  if (accounting === 'off') return;
  mark();
  acc.current = acc.stack.pop() ?? null;
}

// Only the frames that open a stream make a flow. A frame for a stream that is already
// gone (a WINDOW after the response, a REQ_END after the DONE) is cleanup, unowned
// under ADR-0018 point 7. (A throwaway flow here was the books bug fixed in pass 4:
// its CPU was never sent as COST and never counted as pending.)
const OPENS = new Set(['REQ_HEAD', 'WS_CONNECT']);

function dispatch(frame) {
  const known = streams.get(frame.id)?.flow ?? null;
  const flow = known ?? (OPENS.has(frame.kind) ? newFlow(frame.id) : null);
  als.run(flow, () => {
    enterFlow(flow);
    try {
      deliver(frame, flow);
    } finally {
      leaveFlow();
    }
  });
}

function deliver(frame, flow) {
  const stream = streams.get(frame.id);
  switch (frame.kind) {
    case 'REQ_HEAD':
      return onRequest(frame, flow);
    case 'REQ_BODY':
      return stream?.req.push(frame.body);
    case 'REQ_END':
      return stream?.req.push(null);
    case 'CANCEL':
      return cancel(frame.id);
    case 'WINDOW':
      return stream?.res?.grant(frame.bytes);
    case 'WS_CONNECT':
      return onUpgrade(frame, flow);
    case 'WS_RECV':
      return stream?.ws?.receive(frame.wsKind, frame.body);
    case 'WS_DISCONNECT':
      return stream?.ws?.disconnect(frame.code);
    default:
      return fatal(`unexpected ${frame.kind}`);
  }
}

// ---- HTTP -----------------------------------------------------------------

function onRequest(frame, flow) {
  const req = new IncomingMessage(frame);
  const res = new OutgoingResponse(frame.id, flow);
  // Node's ServerResponse carries its request and socket; @remix-run/node-fetch-server
  // (React Router's listener) reads `res.req.httpVersionMajor` and `res.req.method`.
  res.req = req;
  res.socket = req.socket;
  res.connection = req.socket;
  streams.set(frame.id, { flow, req, res, ws: null });
  res.on('finish', () => {
    emit(flow, encodeRespEnd(frame.id));
    closeFlow(flow, encodeDone(frame.id, 0));
    streams.delete(frame.id);
  });
  res.on('close', () => {
    if (!res.writableFinished && streams.has(frame.id)) {
      closeFlow(flow, encodeDone(frame.id, 1)); // aborted: the client went away
      streams.delete(frame.id);
    }
  });
  // A microtask, created inside `als.run(flow)`, so the app's code keeps the flow
  // and a synchronous throw becomes a failed stream instead of a dead bootstrap.
  Promise.resolve()
    .then(() => (fetchStyle ? serveFetch(req, res, handler) : handler(req, res)))
    .catch((err) => failStream(frame.id, err));
}

async function serveFetch(req, res, app) {
  const headers = new Headers();
  for (let i = 0; i < req.rawHeaders.length; i += 2) {
    const name = req.rawHeaders[i].toLowerCase();
    if (!DROPPED.has(name)) headers.append(name, req.rawHeaders[i + 1]);
  }
  const url = new URL(req.url, `http://${req.headers.host ?? 'localhost'}`);
  const init = { method: req.method, headers };
  if (req.method !== 'GET' && req.method !== 'HEAD') {
    init.body = Readable.toWeb(req);
    init.duplex = 'half';
  }
  const response = await app.fetch(new Request(url, init));
  res.statusCode = response.status;
  res.statusMessage = response.statusText;
  for (const [name, value] of response.headers) res.appendHeader(name, value);
  if (response.body !== null) {
    for await (const chunk of response.body) {
      if (!res.write(chunk)) await once(res, 'drain');
    }
  }
  res.end();
}

function cancel(id) {
  const stream = streams.get(id);
  if (!stream) return;
  streams.delete(id);
  stream.req.destroy();
  stream.res?.destroy();
  stream.ws?.destroy();
  closeFlow(stream.flow, encodeDone(id, 1));
}

function failStream(id, err) {
  const stream = streams.get(id);
  if (!stream) return;
  process.stderr.write(`blastit view: stream ${id} failed: ${err?.message ?? err}\n`);
  if (!stream.res.headersSent) {
    stream.res.statusCode = 500;
    stream.res.end('handler failed');
  } else {
    stream.res.destroy();
  }
}

class IncomingMessage extends Readable {
  constructor(frame) {
    super({ highWaterMark: CHUNK });
    this.method = frame.method;
    this.url = frame.target;
    this.httpVersion = '1.1';
    this.httpVersionMajor = 1;
    this.httpVersionMinor = 1;
    this.rawHeaders = frame.headers ?? [];
    this.headers = {};
    for (let i = 0; i < this.rawHeaders.length; i += 2) {
      const name = this.rawHeaders[i].toLowerCase();
      const value = this.rawHeaders[i + 1];
      const previous = this.headers[name];
      this.headers[name] = previous === undefined ? value : `${previous}${name === 'cookie' ? '; ' : ', '}${value}`;
    }
    this.socket = new SocketStub(frame);
    this.connection = this.socket;
    this.complete = false;
  }

  _read() {}
}

class SocketStub extends EventEmitter {
  constructor(frame) {
    super();
    this.remoteAddress = frame.remoteAddr;
    this.remotePort = Number(String(frame.peerAddr ?? '').split(':').pop()) || 0;
    this.encrypted = frame.scheme === 'https';
    this.localPort = frame.serverPort;
    this.readable = true;
    this.writable = true;
  }

  setTimeout() { return this; }
  setNoDelay() { return this; }
  setKeepAlive() { return this; }
  ref() { return this; }
  unref() { return this; }
  destroy() { return this; }
}

class OutgoingResponse extends Writable {
  constructor(id, flow) {
    super({ highWaterMark: CHUNK });
    this.id = id;
    this.flow = flow;
    this.statusCode = 200;
    this.statusMessage = '';
    this.headersSent = false;
    this.headerList = [];
    this.credit = INITIAL_WINDOW;
    this.held = null;
  }

  setHeader(name, value) {
    const key = String(name).toLowerCase();
    this.headerList = this.headerList.filter(([n]) => n !== key);
    for (const v of [value].flat()) this.headerList.push([key, String(v)]);
    return this;
  }

  appendHeader(name, value) {
    this.headerList.push([String(name).toLowerCase(), String(value)]);
    return this;
  }

  getHeader(name) {
    const values = this.headerList.filter(([n]) => n === String(name).toLowerCase()).map(([, v]) => v);
    if (values.length === 0) return undefined;
    return values.length === 1 ? values[0] : values;
  }

  hasHeader(name) {
    return this.getHeader(name) !== undefined;
  }

  removeHeader(name) {
    const key = String(name).toLowerCase();
    this.headerList = this.headerList.filter(([n]) => n !== key);
  }

  getHeaderNames() {
    return [...new Set(this.headerList.map(([n]) => n))];
  }

  writeHead(status, ...rest) {
    this.statusCode = status;
    let headers;
    for (const arg of rest) {
      if (typeof arg === 'string') this.statusMessage = arg;
      else if (arg) headers = arg;
    }
    if (headers !== undefined) {
      const entries = Array.isArray(headers) ? headers : Object.entries(headers);
      for (const [name, value] of entries) this.setHeader(name, value);
    }
    this.flushHead();
    return this;
  }

  flushHead() {
    if (this.headersSent) return;
    this.headersSent = true;
    emit(this.flow, encodeRespHead(this.id, this.statusCode, this.statusMessage, this.headerList.flat()));
  }

  flushHeaders() {
    this.flushHead();
  }

  // Each frame sent is charged to the credit the client granted; WINDOW
  // refills it and fires `drain` through Writable's own bookkeeping.
  _write(chunk, _encoding, callback) {
    this.flushHead();
    this.sendBody(chunk, 0, callback);
  }

  sendBody(chunk, offset, callback) {
    let at = offset;
    while (at < chunk.length) {
      if (this.credit <= 0) {
        this.held = () => this.sendBody(chunk, at, callback);
        return;
      }
      const n = Math.min(CHUNK, this.credit, chunk.length - at);
      emit(this.flow, encodeRespBody(this.id, chunk.subarray(at, at + n)));
      this.credit -= n;
      at += n;
    }
    callback();
  }

  grant(bytes) {
    this.credit += bytes;
    const held = this.held;
    if (held) {
      this.held = null;
      held();
    }
  }

  _final(callback) {
    this.flushHead();
    callback();
  }
}

// ---- websockets -----------------------------------------------------------

function onUpgrade(frame, flow) {
  const req = new IncomingMessage(frame);
  const socket = new WsSocket(frame.id, flow);
  streams.set(frame.id, { flow, req, res: null, ws: socket });
  socket.on('finish', () => {
    closeFlow(flow, encodeDone(frame.id, 0));
    streams.delete(frame.id);
  });
  if (upgrade === null) {
    sock.write(encodeRespHead(frame.id, 403, 'Forbidden', []));
    sock.write(encodeRespEnd(frame.id));
    sock.write(encodeDone(frame.id, 0));
    streams.delete(frame.id);
    return;
  }
  try {
    upgrade(req, socket, Buffer.alloc(0));
  } catch (err) {
    failStream(frame.id, err);
  }
}

// The socket `ws` writes its 101 head and its server frames into. Writes are
// parsed into messages (`WS_ACCEPT`, `WS_SEND`); `WS_RECV` becomes a masked
// client frame that `ws` reads.
class WsSocket extends Duplex {
  constructor(id, flow) {
    super({ allowHalfOpen: true });
    this.id = id;
    this.flow = flow;
    this.accepted = false;
    this.pending = Buffer.alloc(0);
  }

  _read() {}

  _write(chunk, _encoding, callback) {
    this.pending = Buffer.concat([this.pending, chunk]);
    try {
      if (!this.accepted && !this.acceptHead()) return callback();
      this.drainFrames();
    } catch (err) {
      return callback(err);
    }
    callback();
  }

  acceptHead() {
    const end = this.pending.indexOf('\r\n\r\n');
    if (end < 0) return false;
    const [status, ...lines] = this.pending.subarray(0, end).toString('latin1').split('\r\n');
    this.pending = this.pending.subarray(end + 4);
    if (!status.startsWith('HTTP/1.1 101')) {
      const code = Number(status.split(' ')[1]);
      sock.write(encodeRespHead(this.id, code, status.split(' ').slice(2).join(' '), []));
      sock.write(encodeRespEnd(this.id));
      this.end();
      return false;
    }
    const headers = [];
    let subprotocol = '';
    for (const line of lines) {
      const colon = line.indexOf(':');
      const name = line.slice(0, colon).trim();
      const value = line.slice(colon + 1).trim();
      if (name.toLowerCase() === 'sec-websocket-protocol') subprotocol = value;
      if (name.toLowerCase().startsWith('sec-websocket-')) continue;
      headers.push(name, value);
    }
    this.accepted = true;
    sock.write(encodeWsAccept(this.id, subprotocol, headers));
    return true;
  }

  drainFrames() {
    for (;;) {
      const frame = wsParse(this.pending);
      if (frame == null) return;
      this.pending = this.pending.subarray(frame.consumed);
      if (!frame.fin) throw new Error('fragmented websocket messages are outside the spike');
      if (frame.opcode === 0x1) emit(this.flow, encodeWsSend(this.id, KIND_TEXT, frame.payload));
      else if (frame.opcode === 0x2) emit(this.flow, encodeWsSend(this.id, KIND_BYTES, frame.payload));
      else if (frame.opcode === 0x8) emit(this.flow, encodeWsSend(this.id, KIND_CLOSE, frame.payload));
      // Pings and pongs are answered by `ws`, so the spike does not forward them.
    }
  }

  // WS_RECV: the client's message, re-framed as the client-side frame `ws` reads.
  receive(kind, data) {
    const opcode = kind === KIND_TEXT ? 0x1 : 0x2;
    this.push(wsEncode(opcode, data, randomBytes(4)));
  }

  // WS_DISCONNECT: the client's close, delivered as a masked close frame, then EOF.
  disconnect(code) {
    const reason = Buffer.alloc(2);
    reason.writeUInt16BE(code);
    this.push(wsEncode(0x8, reason, randomBytes(4)));
    this.push(null);
  }

  setTimeout() { return this; }
  setNoDelay() { return this; }
  setKeepAlive() { return this; }
  ref() { return this; }
  unref() { return this; }
}
