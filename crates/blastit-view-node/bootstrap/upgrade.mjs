// The websocket glue of a Node view (ADR-0018 point 8). `blastit-view-node` composes
// it into the sealed bootstrap with view.mjs (ADR-0018 point 4), so the application's
// tree never supplies it and no file of it is loaded by name.
//
// `Upgrades` owns every websocket stream. It takes the scheduler's WS_* frames,
// hands each upgrade to the app's `upgrade(req, socket, head)` export (or to
// Vite's HMR socket in `dev`), and answers the scheduler. `UpgradeSocket` is the
// socket that export gets: a Duplex that `ws` and `@hono/node-ws` take for a TCP
// socket, bridged to view.chan:
//   - what `ws` writes: the 101 head becomes WS_ACCEPT (the handshake and framing
//     headers are http's, and are dropped); a non-101 head is the refusal; each
//     message and each ping becomes a WS_SEND, paid for from the download credit
//     http grants by WINDOW, so `ws` waits while the credit is spent;
//   - what the scheduler sends: WS_RECV becomes one masked RFC 6455 frame, WS_PONG
//     a masked pong (`ws` emits 'pong'), and WS_DISCONNECT a close frame carrying
//     its code, then the end of the stream, so `ws` finishes with that code (a
//     dropped client's 1001 is a clean close for `ws`, never 1006);
//   - what the view acknowledges: each WS_RECV and WS_PONG is answered with a
//     WINDOW once it is pushed into the readable side for `ws` to read, its credit
//     the message's length (at least 1), so the scheduler keeps only a few of a
//     flood's messages in this view. A frame still held in the view's queue is not
//     acknowledged.
// A refusal body (what `ws` writes after a non-101 head) is paid from the download
// credit http grants by WINDOW, which starts at the initial window (1 MiB). The bytes
// that fit that credit go out; a chunk past it cuts the answer off once: RESP_ABORT,
// then DONE errored, and the socket is destroyed. The view keeps serving, and nothing
// the app writes after that reaches the scheduler.
// An unsolicited pong is dropped; a continuation or a fragment closes 1003; a
// malformed control frame closes 1002 (shim ws.rs). Nothing here parses a client's
// bytes.

import { Duplex } from 'node:stream';
import { randomFillSync } from 'node:crypto';

// The download credit a stream starts with: the scheduler's own first window.
const INITIAL_WINDOW = 1024 * 1024;
// One RESP_BODY frame's worth of a refusal body, as view.mjs's CHUNK.
const CHUNK = 256 * 1024;
// The longest head the facade reads before it gives up on the handshake.
const MAX_HEAD = 16 * 1024;
const OP_TEXT = 0x1;
const OP_BINARY = 0x2;
const OP_CLOSE = 0x8;
const OP_PONG = 0xa;
const CLOSE_NORMAL = 1000;
// The close of a socket that goes away: `ws.terminate()`, or the idle clock.
const CLOSE_GOING_AWAY = 1001;
// A socket the view ends itself, before the scheduler's WS_DISCONNECT.
const CLOSE_INTERNAL = 1011;
// The DONE outcomes the facade answers with (blastit-frame's DoneOutcome codes).
const DONE_COMPLETED = 0;
const DONE_ABORTED = 1;
const DONE_ERRORED = 2;
// The headers `http` writes on a 101 itself, and drops from a WS_ACCEPT: the
// `Sec-WebSocket-*` family, and the message framing of a response.
const HTTP_OWNED = new Set(['upgrade', 'connection', 'content-length', 'transfer-encoding', 'trailer', 'keep-alive', 'te', 'proxy-connection']);
const STATUS_LINE = /^HTTP\/1\.[01] (\d{3})(?: (.*))?$/;

/**
 * One upgraded connection. `link` is the bootstrap's end of view.chan:
 *   send(bytes)        writes frames to the scheduler
 *   fault(message)     ends the view (a frame or write the protocol forbids)
 *   log(message)       a plain line on the view's stderr
 *   entryName          the entry's file name, for the lines that name it
 *   finished(outcome)  the stream is over: DONE with `outcome`, and forgotten
 * `shim` is the napi shim, `maxFrame` the view's `BLASTIT_FRAME_MAX`.
 */
export class UpgradeSocket extends Duplex {
  #id;
  #shim;
  #link;
  #state = 'connecting';
  #headBuf = Buffer.alloc(0);
  #parser;
  #closeSent = false;
  #aborted = false;
  #failure = '';
  #failed = false;
  // Download credit the scheduler has granted (WINDOW), from the first window on.
  #credit = INITIAL_WINDOW;
  // Frames `ws` wrote that have not gone out yet, in order.
  #outbox = [];
  // The `_write` callback held while the outbox waits for credit.
  #blockedWrite = null;
  #queue = [];
  #refusalCredit = INITIAL_WINDOW;
  // The refusal body's download credit granted in total: the initial window and every
  // WINDOW that arrived while the refusal was being written. The cut line names it.
  #refusalGranted = INITIAL_WINDOW;
  #wanted = false;
  // Scheduler frames waiting for `ws` to read: `{ frame, credit }` for a message or a
  // pong (acknowledged when handed over), `{ end: true }` after the close.

  constructor(id, { shim, maxFrame, link }) {
    super();
    this.#id = id;
    this.#shim = shim;
    this.#link = link;
    this.#parser = new shim.WsOutParser(maxFrame);
    // The scheduler's WS_DISCONNECT ends the readable side; then the socket is done.
    this.on('end', () => this.destroy());
  }

  /** connecting, refusing, open, closed, disconnected or done. */
  get state() {
    return this.#state;
  }

  /** A complete refusal before accept: the head, the body, then the end and DONE. */
  refuse(status, reason, headers, body) {
    if (this.#state !== 'connecting') return;
    this.#sendHead(status, reason, headers);
    this.#refusalBody(body);
    this.#finishRefusal();
  }

  /** WINDOW: the scheduler granted `bytes` more of download credit. */
  grant(bytes) {
    // http grants a refusal's body its window the same way, so the grant pays for it.
    if (this.#state === 'refusing') {
      this.#refusalCredit += bytes;
      this.#refusalGranted += bytes;
    } else {
      this.#credit += bytes;
    }
    this.#flush();
  }

  /** WS_RECV: one message, as one frame for `ws` to read once it reads. */
  receive(binary, data) {
    this.#queue.push({ frame: this.#shim.wsFrame(binary ? OP_BINARY : OP_TEXT, data, randomMask()), credit: creditOf(data) });
    this.#drain();
  }

  /** WS_PONG: the client's pong answers a ping the view sent. `ws` reads it as a masked pong and emits 'pong'. */
  receivePong(data) {
    this.#queue.push({ frame: this.#shim.wsFrame(OP_PONG, data, randomMask()), credit: creditOf(data) });
    this.#drain();
  }

  /** WS_DISCONNECT: `ws` reads the close with `code`, then the end. */
  disconnect(code) {
    if (this.#state === 'connecting' || this.#state === 'refusing') {
      this.abort();
      return true;
    }
    if (this.#state !== 'open' && this.#state !== 'closed') return false;
    this.#state = 'disconnected';
    this.#discardOutbox();
    // The app already ended its socket: nothing will read a close, so the stream
    // is over now and its DONE answers this disconnect.
    if (this.destroyed) {
      this.#finish(DONE_COMPLETED);
      return true;
    }
    const payload = Buffer.alloc(2);
    payload.writeUInt16BE(code);
    this.#queue.push({ frame: this.#shim.wsFrame(OP_CLOSE, payload, randomMask()) }, { end: true });
    this.resume();
    this.#drain();
    return true;
  }

  /** The scheduler ended the stream (CANCEL or a disconnect): DONE aborted, no head. */
  abort() {
    this.#aborted = true;
    // A socket the app already destroyed gets no `_destroy` again: its DONE is now.
    if (this.destroyed) this.#finish(DONE_ABORTED);
    else this.destroy();
  }

  /** The handler failed after accept: the client is closed 1011 with the reason. */
  fail(reason) {
    this.#failure = reason;
    this.#failed = true;
    this.destroy();
  }

  // The socket methods `ws` and `@hono/node-ws` call on a TCP socket.
  setTimeout() { return this; }
  setNoDelay() { return this; }
  setKeepAlive() { return this; }
  ref() { return this; }
  unref() { return this; }

  _read() {
    this.#wanted = true;
    this.#drain();
  }

  _write(chunk, _encoding, callback) {
    try {
      if (this.#state === 'open') {
        this.#parser.feed(chunk);
        for (const event of this.#parser.drain()) this.#enqueue(event);
        this.#flush();
        if (this.#outbox.length > 0 && this.#state === 'open') {
          this.#blockedWrite = callback;
          return;
        }
      } else if (this.#state === 'connecting' || this.#state === 'refusing') {
        this.#writeBeforeAccept(chunk);
      }
    } catch (err) {
      this.#link.fault(`the upgrade export wrote a bad handshake or body (${firstLine(err)}); the view exits`);
    }
    callback();
  }

  _final(callback) {
    if (this.#state === 'connecting') {
      this.#link.log(`no upgrade export in ${this.#link.entryName}, so this websocket is refused with 403`);
      this.refuse(403, 'Forbidden', [['content-length', '0']], Buffer.alloc(0));
    }
    this.#finishRefusal();
    callback();
  }

  _destroy(error, callback) {
    switch (this.#state) {
      case 'connecting':
        if (this.#aborted) this.#finish(DONE_ABORTED);
        else if (error) this.refuse(500, 'Internal Server Error', [['content-length', '0']], Buffer.alloc(0));
        else this.refuse(403, 'Forbidden', [['content-length', '0']], Buffer.alloc(0));
        break;
      case 'refusing':
        if (this.#aborted) {
          this.#link.send(this.#shim.encodeRespAbort(this.#id, 'the upgrade was cancelled'));
          this.#finish(DONE_ABORTED);
        } else {
          this.#finishRefusal();
        }
        break;
      case 'open':
        // The app ended an accepted socket. A destroy with an error, or a failed
        // handler, is a server fault: the client is told 1011. A plain destroy, which
        // `ws.terminate()` makes, is going away: 1001. Either way the stream stays until
        // the scheduler's WS_DISCONNECT (or ends now, when aborted).
        if (this.#aborted) this.#finish(DONE_ABORTED);
        else if (error || this.#failed) this.#close(CLOSE_INTERNAL, this.#failure);
        else this.#close(CLOSE_GOING_AWAY, '');
        break;
      case 'closed':
        if (this.#aborted) this.#finish(DONE_ABORTED);
        break;
      case 'disconnected':
        this.#finish(DONE_COMPLETED);
        break;
      default:
        break;
    }
    this.#discardOutbox();
    callback(error);
  }

  #writeBeforeAccept(chunk) {
    if (this.#state === 'refusing') {
      this.#refusalBody(chunk);
      return;
    }
    this.#headBuf = Buffer.concat([this.#headBuf, chunk]);
    const end = this.#headBuf.indexOf('\r\n\r\n');
    if (end === -1) {
      if (this.#headBuf.length > MAX_HEAD) throw new Error('the upgrade head is over 16 KiB');
      return;
    }
    const { status, reason, headers } = parseHead(this.#headBuf.subarray(0, end).toString('latin1'));
    const rest = this.#headBuf.subarray(end + 4);
    this.#headBuf = Buffer.alloc(0);
    if (status === 101) {
      this.#accept(headers);
      if (rest.length > 0) {
        this.#parser.feed(rest);
        for (const event of this.#parser.drain()) this.#enqueue(event);
      }
      return;
    }
    this.#sendHead(status, reason, headers);
    this.#refusalBody(rest);
  }

  #accept(headers) {
    const offered = headers.find(([name]) => name.toLowerCase() === 'sec-websocket-protocol');
    const subprotocol = offered === undefined ? '' : offered[1];
    const kept = headers.filter(([name]) => !isHttpOwned(name));
    this.#link.send(this.#shim.encodeWsAccept(this.#id, subprotocol, kept.flat()));
    this.#state = 'open';
  }

  // One frame `ws` wrote, as an entry of the outbox. A pong is not sent at all.
  #enqueue(event) {
    if (event.kind === 'message') {
      this.#outbox.push({ kind: 'message', binary: event.binary, data: event.data });
    } else if (event.kind === 'ping') {
      this.#outbox.push({ kind: 'ping', data: event.data });
    } else if (event.kind === 'close') {
      this.#outbox.push({ kind: 'close', code: event.code ?? CLOSE_NORMAL, reason: event.reason });
    } else if (event.kind === 'refuse') {
      this.#link.log(`the app wrote a frame Blastit does not relay (${event.reason}); the websocket is closed ${event.code}`);
      this.#outbox.push({ kind: 'refuse', code: event.code, reason: event.reason });
    }
  }

  // Sends the outbox in order, as far as the download credit allows. A message
  // waits for credit; a close or a refusal ends what `ws` may still send.
  #flush() {
    while (this.#state === 'open' && this.#outbox.length > 0) {
      const item = this.#outbox[0];
      if (item.kind === 'message' || item.kind === 'ping') {
        // What the scheduler spends for the same frame: its length, never less than one
        // byte, so an empty ping cannot leave this credit a byte above the scheduler's.
        const cost = creditOf(item.data);
        if (cost > this.#credit) break;
        this.#credit -= cost;
        this.#outbox.shift();
        this.#link.send(item.kind === 'ping'
          ? this.#shim.encodeWsPing(this.#id, item.data)
          : this.#shim.encodeWsMessage(this.#id, item.binary, item.data));
        continue;
      }
      this.#outbox = [];
      this.#close(item.code, item.reason);
      if (item.kind === 'refuse') this.destroy();
    }
    if (this.#outbox.length === 0 || this.#state !== 'open') this.#unblock();
  }

  #unblock() {
    const callback = this.#blockedWrite;
    this.#blockedWrite = null;
    if (callback) callback();
  }

  #discardOutbox() {
    this.#outbox = [];
    this.#unblock();
  }

  #close(code, reason) {
    if (this.#closeSent) return;
    this.#closeSent = true;
    this.#state = 'closed';
    this.#link.send(this.#shim.encodeWsClose(this.#id, code, reason));
  }

  #sendHead(status, reason, headers) {
    this.#state = 'refusing';
    this.#link.send(this.#shim.encodeRespHead(this.#id, status, reason, headers.flat()));
  }

  // A refusal body goes out within the credit granted so far: the bytes that fit are
  // sent, in CHUNK pieces, and a chunk past them cuts the answer off. The head is out
  // already, so the cut is RESP_ABORT then DONE errored, as view.mjs's failStream does
  // after a head. The socket is destroyed, so the app sees it end, and its later writes
  // are dropped by `_write` in state `done`.
  #refusalBody(chunk) {
    const fits = Math.min(chunk.length, this.#refusalCredit);
    for (let at = 0; at < fits; at += CHUNK) {
      this.#link.send(this.#shim.encodeRespBody(this.#id, chunk.subarray(at, Math.min(at + CHUNK, fits))));
    }
    this.#refusalCredit -= fits;
    if (fits < chunk.length) this.#cutRefusal();
  }

  #cutRefusal() {
    this.#link.log(`the refusal body of this websocket is over the ${this.#refusalGranted} bytes granted to it so far, so it is cut off`);
    this.#link.send(this.#shim.encodeRespAbort(this.#id, 'the refusal body is over the credit granted to it'));
    this.#finish(DONE_ERRORED);
    this.destroy();
  }

  #finishRefusal() {
    if (this.#state !== 'refusing') return;
    this.#link.send(this.#shim.encodeRespEnd(this.#id));
    this.#finish(DONE_COMPLETED);
  }

  #finish(outcome) {
    if (this.#state === 'done') return;
    this.#state = 'done';
    this.#link.finished(outcome);
  }

  #drain() {
    while (this.#wanted && this.#queue.length > 0) {
      const entry = this.#queue.shift();
      if (entry.end) {
        this.#wanted = false;
        this.push(null);
        return;
      }
      this.#wanted = this.push(entry.frame);
      // The message has left this view's queue for `ws`: acknowledge it (one WINDOW per item).
      if (entry.credit !== undefined) this.#link.send(this.#shim.encodeWindow(this.#id, entry.credit));
    }
  }
}

/**
 * The websocket streams of one view: the scheduler's WS_* frames, the app's
 * `upgrade` export (or Vite's HMR socket), and each stream's answer.
 * `deps`: shim, frameMax, emit(id, bytes) (one frame of stream `id` to the scheduler,
 * preceded by its COST), finish(id, outcome) (its DONE, preceded by its COST),
 * fault(message), log(message), busy(id) (a stream id a plain request holds),
 * makeRequest(frame), entryName, hmr (the emitter Vite's HMR socket runs on, or null
 * outside `dev`), loadModule() (the entry's module, for its `upgrade` export).
 */
export class Upgrades {
  #deps;
  #sockets = new Map();

  constructor(deps) {
    this.#deps = deps;
  }

  /** Whether `id` is a websocket this view still holds. */
  has(id) {
    return this.#sockets.has(id);
  }

  /** WS_CONNECT, WS_RECV or WS_DISCONNECT. */
  frame(frame) {
    switch (frame.kind) {
      case 'WS_CONNECT':
        return this.#connect(frame);
      case 'WS_RECV':
      case 'WS_PONG':
        return this.#receive(frame);
      default:
        return this.#disconnect(frame);
    }
  }

  /** CANCEL on a websocket: the scheduler's timeout (never accepted) or its end. */
  cancel(id) {
    const socket = this.#sockets.get(id);
    if (socket.state === 'connecting') this.#deps.log('the upgrade handler did not accept or refuse in time');
    socket.abort();
  }

  /** WINDOW on a websocket: the scheduler granted download credit. */
  grant(id, bytes) {
    this.#sockets.get(id)?.grant(bytes);
  }

  #connect(frame) {
    const { shim, maxFrame, busy, makeRequest, log, fault } = this.#deps;
    if (this.#sockets.has(frame.id) || busy(frame.id)) {
      fault(`the scheduler opened upgrade ${frame.id} twice; this is a Blastit bug`);
    }
    const socket = new UpgradeSocket(frame.id, { shim, maxFrame, link: this.#linkFor(frame.id) });
    socket.remoteAddress = frame.remoteAddr;
    this.#sockets.set(frame.id, socket);
    const req = makeRequest(frame);
    if (req.url === null) {
      socket.refuse(400, 'Bad Request', [['content-length', '0']], Buffer.alloc(0));
      return;
    }
    Promise.resolve()
      .then(async () => {
        const handler = await this.#handlerFor(frame.subprotocols ?? []);
        if (handler === null) {
          log(`no upgrade export in ${this.#deps.entryName}, so this websocket is refused with 403`);
          socket.refuse(403, 'Forbidden', [['content-length', '0']], Buffer.alloc(0));
          return;
        }
        await handler(req, socket, Buffer.alloc(0));
      })
      .catch((err) => this.#failed(frame.id, socket, err));
  }

  // The function that takes an upgrade: Vite's HMR socket for a `vite-hmr` request
  // in `dev`, otherwise the entry's `upgrade` export. `null` when the app has none.
  async #handlerFor(subprotocols) {
    const { hmr, loadModule, log } = this.#deps;
    if (hmr !== null && subprotocols.includes('vite-hmr')) {
      return (req, socket, head) => hmr.emit('upgrade', req, socket, head);
    }
    let module;
    try {
      module = await loadModule();
    } catch (err) {
      log(`the entry did not load: ${firstLine(err)}`);
      throw err;
    }
    return typeof module.upgrade === 'function' ? module.upgrade : null;
  }

  // A handler that throws is a refusal (500, no detail) before accept. After it, the
  // socket is closed 1011, with the reason as the close's text.
  #failed(id, socket, err) {
    this.#deps.log(`the upgrade handler failed: ${err?.name ?? 'error'}`);
    if (socket.state === 'connecting') {
      socket.refuse(500, 'Internal Server Error', [['content-type', 'text/plain'], ['content-length', '14']], Buffer.from('handler failed'));
    } else {
      socket.fail('handler failed');
    }
  }

  #receive(frame) {
    const socket = this.#sockets.get(frame.id);
    if (socket === undefined) {
      this.#deps.fault(`the scheduler sent a websocket message for upgrade ${frame.id}, which has ended`);
    }
    // The view closed first: a message the client sent before it learned of the close is dropped.
    if (socket.state === 'closed') return;
    if (socket.state !== 'open') this.#deps.fault(`the scheduler sent a websocket message on a socket that is ${socket.state}`);
    if (frame.kind === 'WS_PONG') socket.receivePong(frame.body);
    else socket.receive(frame.binary, frame.body);
  }

  #disconnect(frame) {
    const socket = this.#sockets.get(frame.id);
    if (socket !== undefined && (socket.state === 'connecting' || socket.state === 'refusing')) {
      this.#deps.log('the client left before the upgrade was accepted');
    }
    if (socket === undefined || !socket.disconnect(frame.code)) {
      this.#deps.fault(`the scheduler closed upgrade ${frame.id}, which is not open`);
    }
  }

  #linkFor(id) {
    const { emit, finish, fault, log, entryName } = this.#deps;
    return {
      send: (bytes) => emit(id, bytes),
      fault,
      log,
      entryName,
      finished: (outcome) => {
        this.#sockets.delete(id);
        finish(id, outcome);
      },
    };
  }
}

/** A head's status, reason and header pairs. A line with no name is refused. */
function parseHead(text) {
  const [statusLine, ...lines] = text.split('\r\n');
  const match = STATUS_LINE.exec(statusLine);
  if (match === null) throw new Error('the socket was written something other than an HTTP head');
  const headers = lines.map((line) => {
    const colon = line.indexOf(':');
    if (colon <= 0) throw new Error('an upgrade head has a line with no name');
    return [line.slice(0, colon).trim(), line.slice(colon + 1).trim()];
  });
  return { status: Number(match[1]), reason: match[2] ?? '', headers };
}

function isHttpOwned(name) {
  const lower = name.toLowerCase();
  return lower.startsWith('sec-websocket-') || HTTP_OWNED.has(lower);
}

/** The first line of an error's message: what a stderr line can name, with no payload. */
function firstLine(err) {
  return String(err?.message ?? err?.name ?? err).split('\n')[0];
}

/**
 * The credit a message or a ping costs: its length, and never less than one byte, as
 * `WsMessage::credit` counts it. It is the `bytes` of the acknowledgement a WS_RECV gets:
 * the scheduler counts one ack per frame and ignores its bytes, so this value is for the
 * frame's readers, not for the scheduler's arithmetic.
 */
function creditOf(data) {
  return Math.max(data.length, 1);
}

/** A fresh mask for a frame the view writes for `ws` to read (RFC 6455 §5.3). */
function randomMask() {
  return randomFillSync(Buffer.alloc(4));
}
