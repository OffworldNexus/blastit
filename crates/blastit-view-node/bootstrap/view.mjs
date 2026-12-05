// The view bootstrap: the one module a Blastit-spawned `node` runs (ADR-0018
// points 1-5). `blastit-view-node` embeds this file, writes it 0444 into a 0555
// directory at spawn, and pins it, so the application's tree never supplies it.
//
// Run as: node --disable-proto=delete <bootstrap>/view.mjs --view-fd=N --shim=<.node> --entry=<module>
// The flags come from the spawn, never from the environment.
//
// It reads view.chan through net.Socket({ fd }) and hands the bytes to the
// sans-IO shim. Each stream gets an IncomingMessage/ServerResponse pair (or a
// fetch Request/Response bridge). Every websocket upgrade is answered 403 (#174).
// There is no per-flow accounting in this file (#220).

import net from 'node:net';
import { EventEmitter, once } from 'node:events';
import { Readable, Writable } from 'node:stream';
import { createRequire } from 'node:module';
import { pathToFileURL } from 'node:url';

// blastit-frame's INITIAL_WINDOW: the body credit each stream starts with.
const INITIAL_WINDOW = 1024 * 1024;
// One RESP_BODY frame, well under the 1 MiB frame ceiling.
const CHUNK = 256 * 1024;
// The DONE outcomes the scheduler reads (blastit-frame's DoneOutcome codes).
const OUTCOME = { completed: 0, aborted: 1, errored: 2 };
// The header that carries the scheme http terminated the connection with. A client
// cannot set it: any copy a request sends is dropped by `framedHeaders`, and the one
// the application sees is written from REQ_HEAD.
const SCHEME_HEADER = 'x-blastit-scheme';
// Hop-by-hop and framing headers a fetch Request must not carry from the facade.
const DROPPED = new Set(['connection', 'keep-alive', 'transfer-encoding', 'upgrade', 'host', 'content-length', 'te', 'trailer', 'proxy-connection']);

function fatal(message) {
  process.stderr.write(`blastit view: ${message}\n`);
  process.exit(1);
}

function parseFlags(args) {
  return Object.fromEntries(
    args.map((arg) => {
      const match = /^--([a-z-]+)=(.*)$/s.exec(arg);
      if (match === null) fatal(`bad argument ${JSON.stringify(arg.slice(0, 40))}`);
      return [match[1], match[2]];
    }),
  );
}

const flags = parseFlags(process.argv.slice(2));
const require = createRequire(import.meta.url);
const shim = require(flags.shim);
const { Codec, encodeReady, encodeRespHead, encodeRespBody, encodeRespEnd, encodeRespAbort, encodeDone, encodeWindow } = shim;

// The entry is imported before READY, so its startup code runs first.
// `adapter-node` reads its origin protocol from the request header named by
// PROTOCOL_HEADER (ADR-0018 F5). That header is carried from REQ_HEAD's scheme, so
// a form's CSRF origin is the `http://` or `https://` the client really used.
process.env.PROTOCOL_HEADER = SCHEME_HEADER;
const entry = await import(pathToFileURL(flags.entry).href);

const streams = new Map(); // stream id -> { req, res }
const codec = new Codec();
let sock = null;

// The export that serves requests: `handler` wins over `default`, and each must
// be a (req, res) function or an object with `fetch`. Anything else is null.
function pick(module) {
  for (const name of ['handler', 'default']) {
    const value = module[name];
    if (value === undefined) continue;
    if (typeof value === 'function') return { name, app: value, fetchStyle: false };
    if (value !== null && typeof value === 'object' && typeof value.fetch === 'function') {
      return { name, app: value, fetchStyle: true };
    }
    return null;
  }
  return null;
}

// READY is the barrier: the entry is loaded and the channel is up. The export
// check comes after it, so a bad entry is a refusal the supervisor reads.
sock = new net.Socket({ fd: Number(flags['view-fd']), readable: true, writable: true });
sock.write(encodeReady());
const chosen = pick(entry);
if (chosen === null) {
  const found = Object.keys(entry);
  fatal(`the entry exports ${found.length === 0 ? 'nothing' : found.join(', ')}; need handler(req, res), default, or an object with fetch`);
}
process.stderr.write(`blastit view: serving the ${chosen.name} export\n`);
sock.on('data', onData);
sock.on('error', finish);
sock.on('end', finish);

// The end of the channel is the supervisor closing it: leave.
function finish() {
  process.exit(0);
}

function onData(chunk) {
  codec.feed(chunk);
  let frames;
  try {
    frames = codec.drain();
  } catch (err) {
    fatal(`view.chan: ${err.message}`);
  }
  for (const frame of frames) dispatch(frame);
}

function dispatch(frame) {
  switch (frame.kind) {
    case 'REQ_HEAD':
      return onRequest(frame);
    case 'REQ_BODY':
      return streams.get(frame.id)?.req.pushBody(frame.body);
    case 'REQ_END':
      return streams.get(frame.id)?.req.endBody();
    case 'CANCEL':
      return cancel(frame.id);
    case 'WINDOW':
      return streams.get(frame.id)?.res.grant(frame.bytes);
    default:
      return fatal(`unexpected ${frame.kind}`);
  }
}

// Runs `send` once for a stream that is still open. A stream that already
// finished or was cancelled gets nothing more.
function settle(id, send) {
  if (!streams.has(id)) return;
  streams.delete(id);
  send();
}

// ---- HTTP -----------------------------------------------------------------

function isUpgrade(req) {
  return req.headers.upgrade !== undefined;
}

function onRequest(frame) {
  const req = new IncomingMessage(frame);
  const res = new OutgoingResponse(frame.id);
  // Node's ServerResponse carries its request and socket. @remix-run/node-fetch-server
  // (React Router's listener) reads `res.req.httpVersionMajor` and `res.req.method`.
  res.req = req;
  res.socket = req.socket;
  res.connection = req.socket;
  streams.set(frame.id, { req, res });
  res.on('finish', () =>
    settle(frame.id, () => {
      sock.write(encodeRespEnd(frame.id));
      sock.write(encodeDone(frame.id, OUTCOME.completed));
    }),
  );
  res.on('close', () =>
    settle(frame.id, () => {
      if (res.headersSent) sock.write(encodeRespAbort(frame.id));
      sock.write(encodeDone(frame.id, OUTCOME.aborted));
    }),
  );
  res.on('error', (err) => failStream(frame.id, err));
  // A target that is not an origin-form path names no path on this origin, so the
  // application never sees it.
  if (req.url === null) {
    res.writeHead(400, { 'content-length': '0' });
    res.end();
    return;
  }
  // A websocket upgrade never reaches the application: #174 owns that path.
  if (isUpgrade(req)) {
    res.writeHead(403, { 'content-length': '0' });
    res.end();
    return;
  }
  // A microtask, so a synchronous throw becomes a failed stream instead of a dead bootstrap.
  Promise.resolve()
    .then(() => (chosen.fetchStyle ? serveFetch(req, res, chosen.app) : chosen.app(req, res)))
    .catch((err) => failStream(frame.id, err));
}

async function serveFetch(req, res, app) {
  const headers = new Headers();
  for (let i = 0; i < req.rawHeaders.length; i += 2) {
    const name = req.rawHeaders[i].toLowerCase();
    if (!DROPPED.has(name)) headers.append(name, req.rawHeaders[i + 1]);
  }
  // The scheme is the one http terminated the connection with, never a default.
  const scheme = req.socket.encrypted ? 'https' : 'http';
  const host = req.headers.host ?? 'localhost';
  // The host is the client's Host header, and the path is `req.url`, already an
  // origin-form path: a target such as `//evil.example/x` cannot move the host.
  const url = new URL(`${scheme}://${host}${req.url}`);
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

// A failure before the head went out is a 500 with no detail. One after it can
// only break the response off: RESP_ABORT, then DONE errored. The error text is
// never sent to the client, and only its class name reaches stderr.
function failStream(id, err) {
  const stream = streams.get(id);
  if (stream === undefined) return;
  process.stderr.write(`blastit view: stream ${id} failed: ${err?.name ?? 'error'}\n`);
  const { res } = stream;
  if (!res.headersSent) {
    res.statusCode = 500;
    res.end('handler failed');
    return;
  }
  settle(id, () => {
    sock.write(encodeRespAbort(id));
    sock.write(encodeDone(id, OUTCOME.errored));
  });
  res.destroy();
}

// CANCEL from the scheduler: the client is gone. The scheduler already knows, so
// nothing goes back but DONE.
function cancel(id) {
  const stream = streams.get(id);
  if (stream === undefined) return;
  streams.delete(id);
  stream.req.destroy();
  stream.res.destroy();
  sock.write(encodeDone(id, OUTCOME.aborted));
}

// blastit-http de-chunks a chunked request and drops `Transfer-Encoding` as
// hop-by-hop (its contract, pinned by `http_framing`), so a body-carrying request
// reaches the view with no framing header. HTTP/1.1 with neither length nor
// encoding means "no body" to Node apps (SvelteKit's `adapter-node` reads it that
// way), so a body method is re-stated as chunked here. Any other method, and a
// request that names its length, passes through untouched (ADR-0018 F6).
const BODY_METHODS = new Set(['POST', 'PUT', 'PATCH', 'DELETE']);

// The request target as an origin-form path (`/a?b`), with a run of leading slashes
// folded into one. Any other target (absolute form, `*`) is `null`: it names no path
// on this origin. The fold matters: `new URL('//host/x', base)`, which adapters use to
// build the request URL, takes its host from the target, so a request could name its
// own host.
function originForm(target) {
  if (!target.startsWith('/')) return null;
  return `/${target.replace(/^\/+/, '')}`;
}

function framedHeaders(frame) {
  const raw = frame.headers ?? [];
  const kept = [];
  const names = new Set();
  for (let i = 0; i < raw.length; i += 2) {
    const name = raw[i].toLowerCase();
    if (name === SCHEME_HEADER) continue;
    names.add(name);
    kept.push(raw[i], raw[i + 1]);
  }
  kept.push(SCHEME_HEADER, frame.scheme === 'https' ? 'https' : 'http');
  if (BODY_METHODS.has(frame.method) && !names.has('content-length') && !names.has('transfer-encoding')) {
    kept.push('Transfer-Encoding', 'chunked');
  }
  return kept;
}

function headerMap(rawHeaders) {
  const headers = {};
  for (let i = 0; i < rawHeaders.length; i += 2) {
    const name = rawHeaders[i].toLowerCase();
    const value = rawHeaders[i + 1];
    const previous = headers[name];
    headers[name] = previous === undefined ? value : `${previous}${name === 'cookie' ? '; ' : ', '}${value}`;
  }
  return headers;
}

// The request body is pulled, not pushed. A chunk reaches the application only
// when it asks for data, and its credit goes back to the scheduler then, so the
// buffer never holds more than the application asked for.
class IncomingMessage extends Readable {
  constructor(frame) {
    super({ highWaterMark: CHUNK });
    this.id = frame.id;
    this.pending = [];
    this.bodyEnded = false;
    this.wanted = false;
    this.method = frame.method;
    this.url = originForm(frame.target);
    this.httpVersion = '1.1';
    this.httpVersionMajor = 1;
    this.httpVersionMinor = 1;
    this.rawHeaders = framedHeaders(frame);
    this.headers = headerMap(this.rawHeaders);
    this.socket = new SocketStub(frame);
    this.connection = this.socket;
    this.complete = false;
  }

  _read() {
    this.wanted = true;
    this.hand();
  }

  pushBody(chunk) {
    this.pending.push(chunk);
    this.hand();
  }

  endBody() {
    this.bodyEnded = true;
    this.hand();
  }

  hand() {
    while (this.wanted && this.pending.length > 0) {
      const chunk = this.pending.shift();
      if (chunk.length === 0) continue;
      this.wanted = false;
      sock.write(encodeWindow(this.id, chunk.length));
      this.push(chunk);
      return;
    }
    if (this.wanted && this.bodyEnded) {
      this.wanted = false;
      this.push(null);
    }
  }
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

// The response's head goes out with its first write, and each body chunk is
// sent only while the client's credit covers it. A write past the credit waits
// for WINDOW, which fires `drain` through Writable's own bookkeeping.
class OutgoingResponse extends Writable {
  constructor(id) {
    super({ highWaterMark: CHUNK });
    this.id = id;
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
    sock.write(encodeRespHead(this.id, this.statusCode, this.statusMessage, this.headerList.flat()));
  }

  flushHeaders() {
    this.flushHead();
  }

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
      sock.write(encodeRespBody(this.id, chunk.subarray(at, at + n)));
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
