// The view bootstrap: the one module a Blastit-spawned `node` runs (ADR-0018
// points 1-5). This is the editable source. `blastit-view-node` composes it with
// upgrade.mjs, accounting.mjs, pages.mjs and entryless.mjs into one module, seals that in memory, and `node`
// runs it from a descriptor: no bootstrap file or directory exists to be swapped.
// What this module still opens by name is the application's own tree: the entry,
// and in `--mode=vite` (blastit dev, Shared, the project's own install) vite and
// the entry through Vite. The entry is pinned by identity and the owner rule.
//
// Run as: node --disable-proto=delete --preserve-symlinks-main --experimental-detect-module /proc/self/fd/<n> --view-fd=N --shim-fd=M [--entry=<module>] --mode=serve|vite --frame-max=<bytes>
// The flags come from the spawn, never from the environment.
//
// It reads view.chan through net.Socket({ fd }) and hands the bytes to the
// sans-IO shim. Each stream gets an IncomingMessage/ServerResponse pair (or a
// fetch Request/Response bridge). A websocket gets the facade in upgrade.mjs
// (ADR-0018 point 8). Per-flow CPU (ADR-0018 point 7) is `accounting.mjs`: each frame of
// a stream runs as that stream's flow, and every frame the view sends a stream is
// preceded by a COST for the CPU the stream spent since its last send.
//
// `--mode=vite` (blastit dev, ADR-0018 point 6) runs Vite in middleware mode in
// this process: every request passes through `vite.middlewares` first, and the
// entry is loaded through Vite's module graph on a request Vite passes on. Vite
// is imported in that mode only; `serve` never reaches `startVite`. The working
// directory is Vite's root, and `--vite-config=<file>` (`entrypoint vite "<config>"`,
// #543) names the config Vite loads from it; without the flag Vite finds its own.
// `--vite-declared=1` says the Blastfile declares that Vite form, which words the boot line.

import net from 'node:net';
import { EventEmitter, once } from 'node:events';
import { Readable, Writable } from 'node:stream';
import { existsSync, readdirSync, readFileSync, readSync, writeSync } from 'node:fs';
import { basename, isAbsolute, join, relative, sep } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { Upgrades } from './upgrade.mjs';
import { Accounting } from './accounting.mjs';
import { Entryless } from './entryless.mjs';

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
// The Vite majors `blastit dev` supports (#613). A prerelease of one counts: 8.5.0-beta.1 is major 8.
// Any other major is refused at boot, and that refusal names this list.
const SUPPORTED_VITE_MAJORS = [6, 7, 8];
// "6, 7 and 8": the list written out for the sentences that name it.
const SUPPORTED_TEXT = listed(SUPPORTED_VITE_MAJORS, 'and');
// "6, 7 or 8": the same list, for the sentence that names a missing internal.
const SUPPORTED_OR = listed(SUPPORTED_VITE_MAJORS, 'or');

function listed(values, conjunction) {
  const last = values[values.length - 1];
  return values.length < 2 ? String(last) : `${values.slice(0, -1).join(', ')} ${conjunction} ${last}`;
}

function fatal(message) {
  // The line goes straight to fd 2, not through `process.stderr`: a stream write the
  // pipe cannot take at once is queued in libuv, and `process.exit` drops that queue,
  // so the refusal would be lost behind an entry's own large top-level output. fd 2 may
  // be non-blocking (the probe drains it), so EAGAIN is retried for about 2 s, then the
  // view exits anyway. The leading newline starts the line: the trailing newline of an
  // app write that was still queued is dropped with the queue, and the probe quotes
  // only lines that begin with the prefix.
  const bytes = Buffer.from(`\nblastit view: ${message}\n`);
  const deadline = Date.now() + 2000;
  let at = 0;
  while (at < bytes.length && Date.now() < deadline) {
    try {
      at += writeSync(2, bytes, at, bytes.length - at);
    } catch (err) {
      if (err?.code !== 'EAGAIN') break;
      Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 5);
    }
  }
  process.exit(1);
}

// The prefix of a Vite refusal's line, and the most the detail after it may hold: the whole line
// the probe reads, `blastit view: ` (written by `fatal`) and this prefix, is at most 1024 characters
// with the detail's own cut ellipsis (#648).
const VITE_REFUSAL = 'vite did not start: ';
const REFUSAL_CLIP = 1024 - 'blastit view: '.length - VITE_REFUSAL.length - 1;
// The header over a failed build's errors (esbuild and rolldown alike), the location an esbuild
// error line starts with, and the box rolldown draws its error's location in: `╭─[ file:line:col ]`.
const BUILD_FAILED = /^Build failed with \d+ errors?:/;
const ERROR_LOCATION = /^\S.*?:\d+:\d+: /;
const FRAME_LOCATION = /╭─\[\s*(.+?):(\d+):(\d+)\s*\]/;

// The refusal of a Vite that does not start, as one line (#648). A config that does not load fails
// in esbuild, under `Build failed with N error(s):`: the first error's location (file, line, column)
// and its message are kept; its code frame, the stack and any further error are dropped. In
// production the detail stays out, as `failedBy` keeps it out: only the error's class is named.
function viteStartRefusal(err) {
  if (!devSurface) return `${VITE_REFUSAL}${err?.name ?? 'error'}`;
  const lines = String(err?.message ?? err).split('\n');
  const header = lines.findIndex((line) => BUILD_FAILED.test(line));
  const first = header < 0 ? '' : firstError(lines.slice(header + 1));
  const detail = first === '' ? lines[0] : first;
  return `${VITE_REFUSAL}${clip(oneLine(detail), REFUSAL_CLIP)}`;
}

// The first error of a failed build, as `file:line:col: message` (#648). Its message is the lines
// after the header up to the first blank line, indented line (a code frame) or box-drawn line. esbuild
// puts the location on the message's first line (`file:line:col: ERROR: …`); rolldown (Vite 8) puts
// it on its frame line, which the lines after the header are searched for. Empty when there is no
// message.
function firstError(lines) {
  const message = [];
  for (const line of lines) {
    if (line.trim() === '') {
      if (message.length > 0) break;
      continue;
    }
    if (/^\s|[│╵]/.test(line) || (message.length > 0 && ERROR_LOCATION.test(line))) break;
    message.push(line);
  }
  if (message.length === 0 || ERROR_LOCATION.test(message[0])) return message.join(' ');
  const frame = lines.map((line) => FRAME_LOCATION.exec(line)).find((match) => match !== null);
  if (frame === undefined) return message.join(' ');
  return `${projectFile(frame[1]) ?? frame[1]}:${frame[2]}:${frame[3]}: ${message.join(' ')}`;
}

// The napi shim, loaded from the descriptor the child judged before the exec (ADR-0018
// point 4). `process.dlopen` names that inode, where `require` would name a path, and it
// yields the exports `require` does. A load that fails is one line, not a stack.
function loadShim(fd) {
  const holder = { exports: {} };
  try {
    process.dlopen(holder, `/proc/self/fd/${fd}`);
  } catch (err) {
    fatal(`the Blastit napi shim did not load (${String(err?.code ?? err?.name ?? 'error')}); reinstall blastit so its shim matches this version`);
  }
  return holder.exports;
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
if (flags.mode !== 'serve' && flags.mode !== 'vite') fatal('--mode must be serve or vite');
// BLASTIT_FRAME_MAX, from the spawn (the one source of the limit, never the environment).
const frameMax = Number(flags['frame-max']);
if (!Number.isInteger(frameMax) || frameMax <= 0) fatal('--frame-max must be the frame limit in bytes');
const shimFd = Number(flags['shim-fd']);
if (!Number.isInteger(shimFd) || shimFd < 0) fatal('--shim-fd must be the shim descriptor number');
const shim = loadShim(shimFd);
// The project root: the directory the view starts in, read once here.
const root = process.cwd();
// The entry's file, when the Blastfile names one: `--entry` is absent for a Vite view with no
// entry (`ADR-0018` point 6, #520), and nothing here may load one then.
const entryFile = flags.entry;
// The entry's name as the Blastfile writes it (project-relative, `/` separated), or `null` when
// there is no entry file: what a dev answer names when the entry is missing or failed.
const entryName = entryFile === undefined ? null : relative(root, entryFile).split(sep).join('/');
const { Codec, encodeReady, encodeRespHead, encodeRespBody, encodeRespEnd, encodeRespAbort, encodeDone, encodeWindow } = shim;
// Per-flow CPU (ADR-0018 point 7). Started before the entry is imported, so the entry's
// own startup work is unowned rather than unmeasured.
const accounting = new Accounting(() => shim.threadCpuNs());
accounting.start();

// Vite's HMR socket rides this emitter (ADR-0018 point 6): the upgrade facade emits
// `upgrade` for a `vite-hmr` request, and Vite's own WebSocketServer answers it.
const hmrServer = new EventEmitter();
// The entry is imported before READY, so its startup code runs first.
// `adapter-node` reads its origin protocol from the request header named by
// PROTOCOL_HEADER (ADR-0018 F5). That header is carried from REQ_HEAD's scheme, so
// a form's CSRF origin is the `http://` or `https://` the client really used.
process.env.PROTOCOL_HEADER = SCHEME_HEADER;
// `serve` imports the entry before READY, so its startup code runs first. `vite`
// imports Vite instead and leaves the entry to Vite (see loadViteApp).
// The folder Vite is installed in (`node_modules/vite` under it), absolute, from the spawn (#578).
// Vite is imported from there, so a hoisted install in a monorepo's workspace root serves a member.
// `root` stays the project's folder, which is Vite's own root.
const viteInstall = flags['vite-install'];
// The Vite config file a `blastit dev` boot names (`entrypoint vite "<config>"`, #543), absolute,
// or `undefined` for Vite's own lookup in `root`.
const viteConfig = flags['vite-config'];
// Whether the Blastfile declares the Vite form (`entrypoint vite`, #543), which words the boot line:
// the spawn sends `--vite-declared=1` only then, and the entry-less shortcut (#520) sends nothing.
const viteDeclared = flags['vite-declared'] === '1';
// Whether this boot is `blastit dev` (`--surface=dev`, decided by the composition root). Any other
// value, or none, is production: a refusal then names nothing the entry's own code wrote.
const devSurface = flags.surface === 'dev';
// A Vite boot that does not start is the view's one line and an exit, like every other refusal
// here: a malformed package.json or a failed createServer is not an unhandled rejection.
// The project files Vite's load hook named, waiting for their report: a file is reported
// when Vite loads it, before it reads it (`loadReportPlugin`, `#580`), so a save after that
// read is watched. `reporting` is set once `startReport` has run; a load before that (a
// warm-up during `listen`) is covered by the first request that finishes, as before.
const loadedPending = new Set();
let reporting = false;
let vite = null;
// The Vite version startVite found, named by the refusals that check its internals (#613).
let viteVersion = null;
if (flags.mode === 'vite') {
  try {
    vite = await startVite(root, viteInstall, viteConfig);
  } catch (err) {
    fatal(viteStartRefusal(err));
  }
}
// The no-entry answers and the dev failure sentences (`entryless.mjs`), once Vite runs.
const entryless = vite === null
  ? null
  : Entryless.create({
      root,
      entryFile,
      entryName,
      transform: (url, html, original) => vite.transformIndexHtml(url, html, original),
      serve,
      fail: failStream,
    });
// The dev loaded-file report (ADR-0014): `FD:SOURCE`, absent when the boot does not reload.
const report = flags.report === undefined ? null : parseReport(flags.report);
// Its wire layout is blastit_view::loaded's, version 1: one datagram per batch,
// little-endian, `u8 version, u8 flags, u16 source, u32 seq, u16 count, count *
// { u16 len, bytes }`. Flags: 1 boot, 2 resync, 4 hot (a Vite module-graph file).
// A supervisor notice comes back on the same descriptor as `u8 version, u8 'H', u16
// count, count * { u16 len, bytes }`. Declared here, before the first report, so
// the boot path never reads a constant that is not yet initialised.
const REPORT_VERSION = 1;
const REPORT_BOOT = 1;
const REPORT_RESYNC = 2;
const REPORT_HOT = 4;
const REPORT_MAX_PATHS = 64;
// blastit_view::loaded's MAX_BATCH_BYTES and HEADER_BYTES: a batch is cut at either.
const REPORT_MAX_BATCH_BYTES = 32 * 1024;
const REPORT_HEADER_BYTES = 1 + 1 + 2 + 4 + 2;
const REPORT_MAX_PATH = 4096;
const SVELTE_CONFIGS = ['svelte.config.js', 'svelte.config.ts', 'svelte.config.mjs'];
const NOTICE_HOT = 0x48; // 'H'
const NOTICE_BUFFER = Buffer.alloc(REPORT_MAX_PATHS * (REPORT_MAX_PATH + 2) + 4);
// Whether the report end has died (see drainNotices): no further wait is armed then.
let noticesDead = false;
// A Vite view reads the supervisor's notices as they arrive, as well as before each
// request: an HMR client sends no request, so a save it waits on is read here.
if (report !== null && vite !== null) watchNotices();
const LOCKFILES = ['package-lock.json', 'pnpm-lock.yaml', 'yarn.lock', 'bun.lock', 'bun.lockb'];
// The entry's import (ADR-0018 point 5). Under `blastit dev` a failed import is the developer's own
// code, so the refusal says what failed (entryFailure). In production the import is left as it was:
// its failure stays Node's own uncaught error, which no refusal copies (#398).
async function importEntry() {
  const url = pathToFileURL(flags.entry).href;
  if (!devSurface) return import(url);
  try {
    return await import(url);
  } catch (err) {
    fatal(`the entry did not load: ${entryFailure(err)}`);
  }
}

// What a dev refusal says of a failed entry import: `<class>: <first line of its message> (<file>:<line>)`.
// The class is Node's own spelling (`Error [ERR_MODULE_NOT_FOUND]`). The location is project-relative and
// comes from the first stack frame inside the project, when the error has one. A missing package has no
// frame in the project and its message already names the importing file, so no location is added. A
// syntax error has none on Node 22 to 26: the boot adds its line itself (`node --check`, in Rust), so no
// location is written here and one can never be doubled. A missing package also gets the fix as static
// text. One line, control characters as spaces, bounded.
function entryFailure(err) {
  const name = typeof err?.name === 'string' ? err.name : 'Error';
  const cls = typeof err?.code === 'string' && err.code.startsWith('ERR_') ? `${name} [${err.code}]` : name;
  const full = typeof err === 'string' ? err : String(err?.message ?? '');
  const first = full.split('\n')[0].split(`${root}${sep}`).join('');
  const where = sourceOf(err);
  const text = `${cls}${first === '' ? '' : `: ${first}`}${where === null ? '' : ` (${where})`}`;
  const fix = err?.code === 'ERR_MODULE_NOT_FOUND' ? '; install it in the project' : '';
  return clip(oneLine(text), 300) + fix;
}

// The project-relative `file:line` of the first stack frame inside the project, or null. A syntax error
// names none (its stack holds only Node's own frames), so it is never located here.
function sourceOf(err) {
  if (err?.name === 'SyntaxError') return null;
  const stack = typeof err?.stack === 'string' ? err.stack : '';
  // `at … (file:///…/handler.mjs:3:7)`.
  for (const frame of stack.matchAll(/(file:\/\/[^\s()]+):(\d+):\d+/g)) {
    const file = projectFile(frame[1]);
    if (file !== null) return `${file}:${frame[2]}`;
  }
  return null;
}

// `location` (a file URL or a path) as a project-relative `/` path, when it is a file inside the
// project and not one of its dependencies; null otherwise.
function projectFile(location) {
  let path;
  try {
    path = location.startsWith('file:') ? fileURLToPath(location) : location;
  } catch {
    return null;
  }
  if (!isAbsolute(path) || !path.startsWith(`${root}${sep}`) || path.includes(`${sep}node_modules${sep}`)) {
    return null;
  }
  return relative(root, path).split(sep).join('/');
}

// `text`, cut to `max` characters with an ellipsis when it is longer. Characters are code points,
// so a cut never splits a surrogate pair: the slice holds `max + 1` code points whenever `text` does.
function clip(text, max) {
  const head = [...text.slice(0, 2 * max + 2)];
  return head.length > max ? `${head.slice(0, max).join('')}…` : text;
}

// `text` as one line: control characters become spaces.
function oneLine(text) {
  return text.replace(/[\u0000-\u001f\u007f-\u009f]/g, ' ');
}

const entry = vite === null ? await importEntry() : null;

const streams = new Map(); // stream id -> { req, res }
const codec = new Codec(frameMax);
// Every websocket of this view (upgrade.mjs): the scheduler's WS_* frames and the app's upgrade.
const upgrades = new Upgrades({
  shim,
  maxFrame: frameMax,
  fault: fatal,
  log: (message) => process.stderr.write(`blastit view: ${message}\n`),
  busy: (id) => streams.has(id),
  makeRequest: (frame) => {
    const req = new IncomingMessage(frame);
    req.endBody();
    return req;
  },
  emit: sendFrame,
  finish: endStream,
  entryName: entryFile === undefined ? 'this view' : basename(entryFile),
  hmr: vite === null ? null : hmrServer,
  loadModule: vite === null ? async () => entry : loadViteModule,
});
let sock = null;
let chosen = null; // serve mode's export; vite mode loads the entry on demand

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

// Why `pick` found nothing to serve: the key it stopped on with the wrong shape, else
// the exports the module has. The sentence names the key, so the author knows what to fix.
function unusable(module) {
  const wrong = ['handler', 'default'].find((name) => module[name] !== undefined);
  if (wrong !== undefined) return `"${wrong}" is not a (req, res) function or an object with fetch`;
  const found = Object.keys(module);
  if (found.length === 0) return 'exports nothing; add export function handler(req, res) or export default { fetch }';
  return `exports ${found.map((name) => `"${name}"`).join(', ')}; add export function handler(req, res) or export default { fetch }`;
}

// The entry is loaded and its export chosen **before** READY (ADR-0018 point 5): an
// entry with no usable export never crosses the barrier, so the boot probe sees this
// view exit and refuses the boot, naming the file and what is wrong, instead of the
// first request answering `502`.
if (vite === null) {
  chosen = pick(entry);
  if (chosen === null) fatal(unusable(entry));
}
// READY is the barrier: the entry is loaded, its export is chosen and the channel is up.
sock = new net.Socket({ fd: Number(flags['view-fd']), readable: true, writable: true });
sock.write(encodeReady());
if (vite === null) {
  process.stderr.write(`blastit view: serving the ${chosen.name} export\n`);
} else if (entryFile === undefined) {
  const form = viteDeclared
    ? 'vite dev server in the view (entrypoint vite): Vite answers every request'
    : 'vite dev server in the view; no entry: Vite answers every request';
  process.stderr.write(`blastit view: ${form}\n`);
} else {
  process.stderr.write('blastit view: vite dev server in the view; the entry loads on the first request Vite passes on\n');
}
startReport();
reporting = true;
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
  for (const frame of frames) {
    // A frame the facade or a handler cannot take ends the view with a plain line, not
    // a stack trace: the scheduler recycles it as it does any fault. A stream's first
    // frame opens its flow, and every frame runs as its stream's flow (ADR-0018 point 7(1)).
    try {
      if (frame.kind === 'REQ_HEAD' || frame.kind === 'WS_CONNECT') accounting.open(frame.id);
      accounting.within(frame.id, () => dispatch(frame));
    } catch (err) {
      const what = frame.kind.startsWith('WS_') ? 'a websocket message' : 'a request message';
      fatal(`${what} failed: ${err?.name ?? 'error'}`);
    }
  }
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
      if (upgrades.has(frame.id)) return upgrades.cancel(frame.id);
      return cancel(frame.id);
    case 'WINDOW':
      if (upgrades.has(frame.id)) return upgrades.grant(frame.id, frame.bytes);
      return streams.get(frame.id)?.res.grant(frame.bytes);
    case 'WS_CONNECT':
    case 'WS_RECV':
    case 'WS_PONG':
    case 'WS_DISCONNECT':
      return upgrades.frame(frame);
    default:
      return fatal(`unexpected ${frame.kind}`);
  }
}

// Takes stream `id` out of the open set and marks its response settled, so a late
// callback of its handler (a writeHead or a write after CANCEL, say) sends nothing.
// Returns the stream's entry, or undefined when it was not open.
function retire(id) {
  const stream = streams.get(id);
  if (stream === undefined) return undefined;
  streams.delete(id);
  stream.res.settled = true;
  return stream;
}

// Runs `send` once for a stream that is still open. A stream that already
// finished or was cancelled gets nothing more.
function settle(id, send) {
  if (retire(id) === undefined) return;
  send();
}

// Writes one frame of stream `id` to the scheduler, after a COST carrying the CPU the
// stream spent since its last send (ADR-0018 point 7(2)). A stream that spent none sends
// no COST. This is the only write of a frame the client receives.
function sendFrame(id, bytes) {
  const ns = accounting.take(id);
  if (ns > 0) sock.write(shim.encodeCost(id, ns));
  sock.write(bytes);
}

// Ends stream `id` with DONE. The CPU since its last send goes first, as a COST, so no
// COST ever follows DONE (F9), and the flow is closed: CPU its callbacks spend from now
// on is unowned, never charged to the finished stream.
function endStream(id, outcome) {
  const ns = accounting.close(id);
  if (ns > 0) sock.write(shim.encodeCost(id, ns));
  sock.write(encodeDone(id, outcome));
}

// ---- HTTP -----------------------------------------------------------------

// Vite is the project's own: its `vite` (one of SUPPORTED_VITE_MAJORS) from the install folder `--vite-install`
// names (#578): the project's `node_modules`, or the workspace root's when a monorepo hoists it.
// This is the one module this view opens by name besides the entry: `node_modules/vite` under
// that folder is read and imported, under `Shared` in `blastit dev` only, and only with Vite
// installed (`node_view.rs`). A production or `check` boot never calls this (ADR-0018 point 6).
// No socket is opened: Vite's `server.listen()` is never called, but the start Vite runs
// when it listens (`initServer(true)`: the client's `buildStart`, then the `listen(server)`
// of Vite's own environments, which starts the dependency optimizer and the warm-up) is run here,
// so a dependency request is answered (#568). Its HMR socket runs on `hmrServer`, the
// emitter the upgrade facade feeds (ADR-0018 point 6), so nothing binds a port (#283).
// It is not `middlewareMode`, because React Router installs
// its dev SSR middleware only outside it (`@react-router/dev`'s `configureServer`);
// `vite.middlewares` is still the one stack every request enters.
// `watch: null` runs no watcher; the `fs` allow-list is strict, and `.env*` is
// denied beside Vite's own deny list.
async function startVite(root, install, configFile) {
  // Without the flag the install is the project's own folder, the same-folder search a bootstrap
  // run by hand has always made. A flag that is given is absolute, as the spawn judged it: a
  // relative folder would resolve against the project and name the wrong `node_modules` (#578).
  const folder = install ?? root;
  if (!isAbsolute(folder)) fatal('--vite-install must be the absolute folder Vite is installed in');
  const manifest = JSON.parse(readFileSync(join(folder, 'node_modules/vite/package.json'), 'utf8'));
  // A major outside SUPPORTED_VITE_MAJORS is refused by name, too old or too new (#613). The boot
  // refuses it first, before `ready` (#656, `gates/vite_version.rs`); this is the same sentence for
  // a Vite that changed after the boot, when the view restarts.
  if (!SUPPORTED_VITE_MAJORS.includes(Number(String(manifest.version).split('.')[0]))) {
    fatal(`vite ${manifest.version} is installed in ${folder}/node_modules; blastit dev supports vite ${SUPPORTED_TEXT}: install one of them in ${folder} with your package manager (for example npm install vite@${SUPPORTED_VITE_MAJORS.at(-1)} there), then start blastit dev again`);
  }
  viteVersion = manifest.version;
  const target = importTarget(manifest.exports?.['.']) ?? manifest.module ?? manifest.main;
  if (typeof target !== 'string') fatal('vite has no ESM entry');
  const { createServer, DevEnvironment } = await import(
    pathToFileURL(join(folder, 'node_modules/vite', target)).href
  );
  // The phase line, in the format `blastit`'s own phase lines use (`logs::refuse`).
  process.stderr.write(`  ${'vite'.padEnd(10)} starting in the view\n`);
  const server = await createServer({
    root,
    // The config the Blastfile names, when it names one; otherwise Vite's own lookup in `root`.
    ...(configFile === undefined ? {} : { configFile }),
    appType: 'custom',
    plugins: [loadReportPlugin()],
    clearScreen: false,
    logLevel: 'warn',
    server: {
      middlewareMode: false,
      hmr: { server: hmrServer },
      watch: null,
      fs: { strict: true, deny: ['.env*'] },
    },
  });
  verifyViteInternals(server, DevEnvironment, manifest.version);
  // Vite starts its plugins when it listens, and this server never does, so the
  // start it would run runs here, before the first request: `buildStart`, then the
  // `listen(server)` of each environment that is Vite's own `DevEnvironment` (its HMR
  // channel, the dependency optimizer, the warm-up). A plugin's environment may bind a
  // socket in its own `listen`, so it is never started (#283).
  await server.environments.client.pluginContainer.buildStart({});
  await Promise.all(
    Object.values(server.environments)
      .filter((environment) => environment.listen === DevEnvironment.prototype.listen)
      .map((environment) => environment.listen(server)),
  );
  return server;
}

// ---- Vite internals this view relies on (#613) ----------------------------------------
// Each internal is listed once, with where this view uses it. Each was checked on a real
// `createServer` with this view's options, in a scratch project, on the exact versions
// named: vite 6.4.6, 7.3.8 and 8.4.1. A Vite that lacks one is refused at boot by name.
//   DevEnvironment.prototype.listen  startVite: each environment of Vite's own class starts
//                                    with listen(server) (its HMR channel, the warm-up).
//   environments.client              startVite (buildStart), graphFiles, invalidateFile.
//   moduleGraph.idToModuleMap        graphFiles: the modules of each environment (.values()).
//   moduleGraph.getModulesByFile     invalidateFile: the modules a changed file maps to.
//   moduleGraph.invalidateModule     invalidateFile: drops each module the change reaches.
//   module.file                      graphFiles, invalidateFile: a string, or null if virtual.
//   module.importers                 invalidateFile: a Set of the modules that import one.
//                                    The graph is empty at boot, so module.file and
//                                    module.importers are checked by `checkModuleShape` on the
//                                    first module a request loads, once, after that request.
//   watcher.listeners                invalidateFile: Vite's change listeners (`watch: null`
//                                    runs no watcher, so this view runs them).
//   middlewares                      onRequest: every request enters vite.middlewares.
//   transformIndexHtml               onRequest's entry-less page transform (Entryless.create).
//   ssrLoadModule                    loadViteModule: the entry, loaded through Vite's graph.
//   pluginContainer.buildStart       startVite: the plugins' start, before the first request.
//   config.server.hmr.server         the hmr.server emitter startVite passes: Vite's HMR
//                                    socket listens on it, and the upgrade facade feeds it.
//   config                           coldFiles, at boot, reads config.configFile (absent when
//                                    there is no config file: skipped), config.configFileDependencies
//                                    (absent: none) and config.envDir (absent: the root). Only
//                                    `config` itself is checked; those three members are optional.
// A miss exits the view with one line naming the internal and the Vite version (`lacks`).
function lacks(version, name) {
  fatal(`vite ${version} lacks ${name}, which blastit dev relies on: install an official vite ${SUPPORTED_OR} release in the project`);
}

function verifyViteInternals(server, DevEnvironment, version) {
  const missing = (name) => lacks(version, name);
  const isFn = (value) => typeof value === 'function';
  const isObject = (value) => value !== null && typeof value === 'object';
  if (!isFn(DevEnvironment?.prototype?.listen)) missing('DevEnvironment.prototype.listen');
  const environments = server.environments;
  if (!isObject(environments?.client)) missing('environments.client');
  for (const environment of Object.values(environments)) {
    const graph = environment.moduleGraph;
    if (!isObject(graph) || !isFn(graph.idToModuleMap?.values)) missing('moduleGraph.idToModuleMap');
    if (!isFn(graph.getModulesByFile)) missing('moduleGraph.getModulesByFile');
    if (!isFn(graph.invalidateModule)) missing('moduleGraph.invalidateModule');
  }
  if (!isFn(environments.client.pluginContainer?.buildStart)) missing('pluginContainer.buildStart');
  if (!isFn(server.watcher?.listeners)) missing('watcher.listeners');
  if (!isFn(server.middlewares)) missing('middlewares');
  if (!isFn(server.transformIndexHtml)) missing('transformIndexHtml');
  if (!isFn(server.ssrLoadModule)) missing('ssrLoadModule');
  if (!isObject(server.config)) missing('config');
  if (!isFn(server.config.server?.hmr?.server?.on)) missing('config.server.hmr.server');
}

// `module.file` and `module.importers` are checked on the first module a request loads: the
// graph is empty at boot, so this runs once, after the request that first puts a module there
// (`afterRequest`). The response is already written by then, so a miss exits the view by name.
let moduleShapeChecked = false;
function checkModuleShape() {
  if (moduleShapeChecked || vite === null) return;
  for (const environment of Object.values(vite.environments)) {
    for (const mod of environment.moduleGraph.idToModuleMap.values()) {
      moduleShapeChecked = true;
      if (!(typeof mod.file === 'string' || mod.file === null)) lacks(viteVersion, 'module.file');
      if (!(mod.importers instanceof Set)) lacks(viteVersion, 'module.importers');
      return;
    }
  }
}

// The `import` target of a package.json `exports` value, through its conditions.
function importTarget(value) {
  if (typeof value === 'string') return value;
  if (value !== null && typeof value === 'object') return importTarget(value.import ?? value.default);
  return undefined;
}

// The entry, loaded through Vite's module graph (source transforms, HMR tracking)
// on the first request Vite passes on. A failed load is retried by the next
// request, so a fixed file serves without a restart. Its message goes to stderr,
// because a dev boot's terminal is the operator's own.
let appLoad = null;
let appModule = null;
// The entry's module namespace, which the upgrade export is read from too.
function loadViteModule() {
  // No entry file, so no module: the view exports no `upgrade` (`upgrade.mjs` refuses 403).
  if (entryFile === undefined) return Promise.resolve({});
  appModule ??= vite
    .ssrLoadModule(`/${entryName}`)
    .catch((err) => {
      appModule = null;
      throw err;
    });
  return appModule;
}

function loadViteApp() {
  appLoad ??= loadViteModule()
    .then((module) => {
      const app = pick(module);
      if (app === null) throw new Error(unusable(module));
      return app;
    })
    .catch((err) => {
      appLoad = null;
      entryless.markEntryError(err);
      process.stderr.write(`blastit view: the entry did not load: ${String(err?.message ?? err).split('\n')[0]}\n`);
      throw err;
    });
  return appLoad;
}

// Runs the application's export for one request. A microtask, so a synchronous
// throw becomes a failed stream instead of a dead bootstrap.
function serve(id, req, res, app) {
  Promise.resolve()
    .then(async () => {
      const target = app ?? (await loadViteApp());
      return target.fetchStyle ? serveFetch(req, res, target.app) : target.app(req, res);
    })
    .catch((err) => failStream(id, err));
}

function parseReport(text) {
  const [fd, source] = text.split(':').map(Number);
  if (!Number.isInteger(fd) || !Number.isInteger(source)) fatal(`bad --report ${JSON.stringify(text)}`);
  return { fd, source, seq: 0, resync: false, reported: new Set() };
}

// Files a restart is for: the ones a view reads outside the module graph, which
// `watch: null` leaves to nobody (ADR-0018 point 6). In a Vite project: the config
// and what it imports, the `.env*` files of the root and of `envDir`, the
// `svelte.config.*` files, and the package and lock files. Without Vite: the entry.
function coldFiles() {
  const files = [join(root, 'package.json'), ...LOCKFILES.map((name) => join(root, name))];
  if (vite === null) {
    files.push(flags.entry);
  } else {
    const { configFile, configFileDependencies = [], envDir } = vite.config;
    files.push(configFile, ...configFileDependencies, ...SVELTE_CONFIGS.map((name) => join(root, name)));
    files.push(...envFiles(root), ...envFiles(envDir ?? root));
  }
  return [...new Set(files)].filter((file) => typeof file === 'string' && existsSync(file));
}

// The `.env` and `.env.<mode>` files of one directory.
function envFiles(dir) {
  try {
    return readdirSync(dir).filter((name) => name === '.env' || name.startsWith('.env.')).map((name) => join(dir, name));
  } catch {
    return [];
  }
}

// The batches `paths` is sent as: blastit_view::loaded::chunks cuts them, at most
// REPORT_MAX_PATHS paths and REPORT_MAX_BATCH_BYTES encoded bytes per batch, so a
// batch the supervisor would refuse whole is never sent.
function reportChunks(paths) {
  const chunks = [];
  let chunk = [];
  let bytes = REPORT_HEADER_BYTES;
  for (const path of paths) {
    const size = 2 + Buffer.byteLength(path, 'utf8');
    if (chunk.length > 0 && (chunk.length >= REPORT_MAX_PATHS || bytes + size > REPORT_MAX_BATCH_BYTES)) {
      chunks.push(chunk);
      chunk = [];
      bytes = REPORT_HEADER_BYTES;
    }
    chunk.push(path);
    bytes += size;
  }
  if (chunk.length > 0) chunks.push(chunk);
  return chunks;
}

// Sends one stream of batches: the boot batch (empty, or the first chunk) starts it.
// A refused write leaves its paths unreported, so the next scan sends them again, and
// the batch after says `resync`.
function sendReport(paths, boot, hot) {
  if (report === null) return;
  // A path the supervisor would refuse (empty, or longer than a path may be) is not sent.
  const admitted = paths.filter((path) => path.length > 0 && Buffer.byteLength(path, 'utf8') <= REPORT_MAX_PATH);
  const chunks = reportChunks(admitted);
  if (chunks.length === 0) chunks.push([]);
  for (const [index, chunk] of chunks.entries()) {
    const flags = (boot && index === 0 ? REPORT_BOOT : 0) | (report.resync ? REPORT_RESYNC : 0) | (hot ? REPORT_HOT : 0);
    try {
      writeSync(report.fd, encodeBatch(report.seq, flags, chunk));
    } catch (err) {
      process.stderr.write(`blastit view: report: ${err?.code ?? err?.name ?? 'error'}\n`);
      report.resync = true;
      continue;
    }
    report.seq += 1;
    report.resync = false;
    for (const path of chunk) report.reported.add(path);
  }
}

function encodeBatch(seq, flags, paths) {
  const head = Buffer.alloc(10);
  head[0] = REPORT_VERSION;
  head[1] = flags;
  head.writeUInt16LE(report.source, 2);
  head.writeUInt32LE(seq, 4);
  head.writeUInt16LE(paths.length, 8);
  const parts = [head];
  for (const path of paths) {
    const bytes = Buffer.from(path, 'utf8');
    const len = Buffer.alloc(2);
    len.writeUInt16LE(bytes.length, 0);
    parts.push(len, bytes);
  }
  return Buffer.concat(parts);
}

// The boot's first batch, then the cold files. Hot files follow as the graph loads them.
function startReport() {
  sendReport([], true, false);
  sendReport(coldFiles(), false, false);
}

// The module graph's files inside the project and outside `node_modules`, as
// Vite loaded them: the hot set. Every environment's graph is read, so an SSR
// module and a client one are both watched.
function graphFiles() {
  const files = new Set();
  for (const environment of Object.values(vite.environments ?? {})) {
    for (const mod of environment.moduleGraph.idToModuleMap.values()) {
      const file = mod.file;
      // A virtual module has no file on disk, and a dependency under node_modules is
      // not the project's. A module outside the project root (a monorepo package) is.
      if (typeof file !== 'string' || !isAbsolute(file) || file.includes('\0')) continue;
      if (file.includes(`${sep}node_modules${sep}`)) continue;
      files.add(file);
    }
  }
  return [...files];
}

// The plugin that reports a module the moment Vite loads it (`#580`). Its `load` hook runs
// before Vite reads the file, so the report reaches the supervisor before the text is
// read, and a save after that read is watched. A request that is still in flight, or
// one that finished just before the save, can no longer hide a module from the report.
// The hooks return nothing, so Vite's own load and transform are unchanged.
function loadReportPlugin() {
  return {
    name: 'blastit:report-loaded',
    enforce: 'pre',
    load(id) {
      noteLoaded(id);
    },
    transform(_code, id) {
      noteLoaded(id);
    },
  };
}

// Queues `id`'s file for the report when it is a project file: absolute, not a virtual
// module, not under `node_modules`. The queue is flushed once per tick, so a burst of
// loads in one tick is one batch and never one write per module.
function noteLoaded(id) {
  if (!reporting || report === null) return;
  const file = id.split('?', 1)[0];
  if (!isAbsolute(file) || file.includes('\0') || file.includes(`${sep}node_modules${sep}`)) return;
  if (report.reported.has(file) || loadedPending.has(file)) return;
  loadedPending.add(file);
  if (loadedPending.size === 1) queueMicrotask(flushLoaded);
}

// The queued files of one tick, as one report stream (`sendReport`, hot). A file already
// reported is not sent again, so a reload of a module the supervisor knows costs nothing.
function flushLoaded() {
  const files = [...loadedPending];
  loadedPending.clear();
  const fresh = files.filter((file) => !report.reported.has(file));
  if (fresh.length === 0) return;
  try {
    sendReport(fresh, false, true);
  } catch (err) {
    process.stderr.write(`blastit view: report: ${err?.name ?? 'error'}\n`);
  }
}

// Runs after each request: the modules that request loaded are reported, so a save
// to any of them after this point is watched.
function afterRequest() {
  checkModuleShape();
  if (report === null || vite === null) return;
  try {
    const fresh = graphFiles().filter((file) => !report.reported.has(file));
    if (fresh.length > 0) sendReport(fresh, false, true);
  } catch (err) {
    process.stderr.write(`blastit view: report: ${err?.name ?? 'error'}\n`);
  }
}

// The report end is a datagram socket (one notice per datagram), which Node's `net`
// cannot adopt from a descriptor. The shim waits for it to become readable on a thread
// of its own (`watchReadable`, `poll(2)`), so an idle view wakes for no notice and makes
// no periodic call. Each wake drains the notices, then arms the next wait. Each request
// drains them too, so a save the supervisor has already announced is what that request
// renders.
function watchNotices() {
  if (noticesDead) return;
  try {
    shim.watchReadable(report.fd, onNoticeReady);
  } catch (err) {
    stopNotices(err?.code ?? 'no wait thread');
  }
}

// The wait's callback: `readable` is 1 when the report end has input (the shim sends a
// plain number, so the comparison is strict). A peer close is not reported: a datagram
// socket whose peer closed with nothing queued stays quiet, so the wait sleeps on, and
// the view exits through view.chan when the supervisor closes it. The shim sends 0 only
// when the end cannot be waited on at all (POLLERR, POLLNVAL); no further wait is armed.
function onNoticeReady(readable) {
  if (readable !== 1) return stopNotices('the report end cannot be waited on');
  drainNotices();
  watchNotices();
}

// Drains the supervisor's notices: each read takes one datagram. A read that finds
// nothing queued (EAGAIN, the descriptor being non-blocking) ends the drain. A
// zero-length datagram also ends it (`readSync` returns 0): no notice is empty, so the
// rest of the queue is read by the next wait, which returns at once while it is queued.
// Any other read error means the report end is gone: it is logged once, by name, and
// no more waits are armed.
function drainNotices() {
  if (report === null || vite === null || noticesDead) return;
  for (;;) {
    let read;
    try {
      read = readSync(report.fd, NOTICE_BUFFER, 0, NOTICE_BUFFER.length, null);
    } catch (err) {
      if (err?.code !== 'EAGAIN') stopNotices(err?.code ?? err?.name ?? 'error');
      return;
    }
    if (read === 0) return;
    applyNotice(NOTICE_BUFFER.subarray(0, read));
  }
}

function stopNotices(reason) {
  if (noticesDead) return;
  noticesDead = true;
  process.stderr.write(`blastit view: notices: ${reason}; no more supervisor notices are read\n`);
}

// One supervisor notice: `u8 version, u8 'H', u16 count, count * { u16 len, bytes }`.
// Every length is checked against the datagram, so a truncated path is never applied.
function applyNotice(buf) {
  try {
    if (buf.length < 4 || buf[0] !== REPORT_VERSION) {
      process.stderr.write('blastit view: an unknown supervisor notice was ignored\n');
      return;
    }
    if (buf[1] !== NOTICE_HOT) {
      process.stderr.write('blastit view: an unknown supervisor notice was ignored\n');
      return;
    }
    const count = buf.readUInt16LE(2);
    let at = 4;
    for (let i = 0; i < count; i++) {
      if (at + 2 > buf.length) return noticeMalformed();
      const len = buf.readUInt16LE(at);
      at += 2;
      if (at + len > buf.length) return noticeMalformed();
      invalidateFile(buf.toString('utf8', at, at + len));
      at += len;
    }
  } catch (err) {
    process.stderr.write(`blastit view: notice: ${err?.name ?? 'error'}\n`);
  }
}

function noticeMalformed() {
  process.stderr.write('blastit view: a supervisor notice is malformed and was ignored\n');
}

// Vite's own file-change rule, applied here because this view runs no watcher: the
// file's modules, and every module that imports one, are invalidated in each
// environment, so the next request evaluates the new code. The memoised entry is
// loaded again as well, because it may have imported the file.
function invalidateFile(file) {
  for (const environment of Object.values(vite.environments ?? {})) {
    const graph = environment.moduleGraph;
    const stack = [...(graph.getModulesByFile(file) ?? [])];
    const seen = new Set();
    while (stack.length > 0) {
      const mod = stack.pop();
      if (seen.has(mod)) continue;
      seen.add(mod);
      graph.invalidateModule(mod);
      stack.push(...mod.importers);
    }
  }
  appLoad = null;
  appModule = null;
  // Vite's own change listeners run the update: `onFileChange` in each environment, then
  // `handleHMRUpdate`, which sends it on the client environment's hot channel, the
  // `hmr.server` socket a browser holds. Each listener is async, so its rejection is
  // caught here: a plugin that refuses a change logs once and the view keeps serving.
  // The importer walk above runs before any listener's first await, so a request cannot
  // memoise the stale entry in between.
  for (const listener of vite.watcher.listeners('change')) {
    try {
      Promise.resolve(listener(file)).catch(logChangeFailure);
    } catch (err) {
      logChangeFailure(err);
    }
  }
}

function logChangeFailure(err) {
  process.stderr.write(`blastit view: change: ${err?.name ?? 'error'}\n`);
}

function isUpgrade(req) {
  return req.headers.upgrade !== undefined;
}

// The websocket streams are upgrade.mjs's: `upgrades` takes their WS_* frames.

function onRequest(frame) {
  drainNotices();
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
      sendFrame(frame.id, encodeRespEnd(frame.id));
      // A `500` answered for a failed handler is complete on the wire, but the handler did not
      // return from it, so the response ends `errored` (#647).
      endStream(frame.id, res.failedBeforeHead === true ? OUTCOME.errored : OUTCOME.completed);
    }),
  );
  res.on('close', () =>
    settle(frame.id, () => {
      if (res.headersSent) sendFrame(frame.id, encodeRespAbort(frame.id));
      endStream(frame.id, OUTCOME.aborted);
    }),
  );
  res.on('error', (err) => failStream(frame.id, err));
  res.on('finish', afterRequest);
  res.on('close', afterRequest);
  // A target that is not an origin-form path names no path on this origin, so the
  // application never sees it.
  if (req.url === null) {
    res.writeHead(400, { 'content-length': '0' });
    res.end();
    return;
  }
  // A plain request that asks for an upgrade is refused. A real websocket arrives as
  // WS_CONNECT, which upgrade.mjs answers, so this is only the request-shaped case.
  if (isUpgrade(req)) {
    res.writeHead(403, { 'content-length': '0' });
    res.end();
    return;
  }
  if (vite === null) {
    serve(frame.id, req, res, chosen);
    return;
  }
  // Vite's middleware sees the request first: one it answers never reaches the
  // application, and one it passes on (`next()`) does, through `entryless.passOn`. A microtask, as above.
  Promise.resolve()
    .then(() => vite.middlewares(req, res, (err) => (err ? failStream(frame.id, err, 'vite') : entryless.passOn(frame.id, req, res))))
    .catch((err) => failStream(frame.id, err, 'vite'));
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

// A failure before the head went out is a 500. In production it has no detail: the
// error text is never sent to the client. In dev (Vite mode) the 500 names what failed,
// and the text stays in the terminal: `origin` says whether the entry (or its handler)
// failed, or Vite's own transform. A failure before the head is answered with a complete `500`
// and ends `DONE errored`, not `completed`, because the handler did not return (#647). One after the head can only break the response off:
// RESP_ABORT, then DONE errored. Only the error's class name reaches stderr in production;
// in dev the first line of its message reaches stderr too.
function failStream(id, err, origin = 'app') {
  const stream = streams.get(id);
  if (stream === undefined) return;
  process.stderr.write(`blastit view: stream ${id} failed: ${failedBy(err)}\n`);
  const { res } = stream;
  if (!res.headersSent) {
    res.statusCode = 500;
    res.failedBeforeHead = true;
    if (vite === null) {
      res.end('handler failed');
    } else {
      res.setHeader('content-type', 'text/plain; charset=utf-8');
      res.end(origin === 'vite' ? entryless.transformFailure(err) : entryless.devFailure(err));
    }
    return;
  }
  settle(id, () => {
    sendFrame(id, encodeRespAbort(id));
    endStream(id, OUTCOME.errored);
  });
  res.destroy();
}

// What a failure's stderr line names: its class, and in dev (Vite mode) its message's first line.
function failedBy(err) {
  const name = err?.name ?? 'error';
  if (vite === null) return name;
  const first = String(err?.message ?? '').split('\n')[0];
  return first === '' ? name : `${name}: ${first}`;
}

// CANCEL from the scheduler: the client is gone. The scheduler already knows, so
// nothing goes back but DONE.
function cancel(id) {
  const stream = retire(id);
  if (stream === undefined) return;
  stream.req.destroy();
  stream.res.destroy();
  endStream(id, OUTCOME.aborted);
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
    // Set once the stream is over (finished, failed or cancelled): nothing the handler
    // writes after that sends a frame (see `retire`).
    this.settled = false;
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
    if (this.headersSent || this.settled) return;
    this.headersSent = true;
    sendFrame(this.id, encodeRespHead(this.id, this.statusCode, this.statusMessage, this.headerList.flat()));
  }

  flushHeaders() {
    this.flushHead();
  }

  _write(chunk, _encoding, callback) {
    this.flushHead();
    this.sendBody(chunk, 0, callback);
  }

  sendBody(chunk, offset, callback) {
    if (this.settled) {
      callback();
      return;
    }
    let at = offset;
    while (at < chunk.length) {
      if (this.credit <= 0) {
        this.held = () => this.sendBody(chunk, at, callback);
        return;
      }
      const n = Math.min(CHUNK, this.credit, chunk.length - at);
      sendFrame(this.id, encodeRespBody(this.id, chunk.subarray(at, at + n)));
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
