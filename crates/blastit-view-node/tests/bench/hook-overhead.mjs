// The hook overhead of per-flow CPU accounting (ADR-0018 point 7, #220): CPU microseconds
// per request with accounting off and on, for an HTTP-echo-like and a websocket-echo-like
// workload. Off and on alternate, five times each, and the medians are reported.
//
// Run by hand, once per Node version, against the built shim (`make node-shim`):
//   node crates/blastit-view-node/tests/bench/hook-overhead.mjs target/node-shim/libblastit_node-x86_64-gnu.node
//
// Off runs the workload and encodes the frames a request sends. On runs the same work as a
// flow (`open`, `within`), prices each send's COST (`take`), and closes the flow at DONE,
// which is what a view does per request. `process.cpuUsage()` counts this process's user
// and system CPU, so idle time is not in the numbers. The method and results are recorded
// in docs/research/node-cost-hook.md.
import { EventEmitter } from 'node:events';
import { createRequire } from 'node:module';
import { resolve } from 'node:path';
import { Readable, Writable } from 'node:stream';

import { Accounting } from '../../bootstrap/accounting.mjs';

if (!process.argv[2]) {
  console.error('usage: hook-overhead.mjs <libblastit_node-*.node>');
  process.exit(2);
}
const shimPath = resolve(process.argv[2]);
const shim = createRequire(import.meta.url)(shimPath);
const clock = () => shim.threadCpuNs();

const BODY = Buffer.alloc(1024, 0x61);
const MESSAGE = Buffer.alloc(128, 0x62);
const REPS = 5;
const WARMUP = 2000;

// Each run: [workload, concurrency, requests]. Concurrency 32 is the worst case the S0
// spike measured; 1 is the least-loaded one.
const RUNS = [
  ['http', 32, 20000],
  ['ws', 32, 20000],
  ['http', 1, 1000],
  ['ws', 1, 1000],
];

let callbacks = 0;
let sink = 0;
const tally = () => {
  callbacks += 1;
};

// About 28 callbacks of an HTTP echo: a request body of four chunks through a stream,
// six awaits, four `nextTick`s, four `setImmediate`s and two timers, as S0 counted them.
async function httpEcho() {
  const chunks = [];
  for await (const chunk of Readable.from([BODY, BODY, BODY, BODY])) {
    tally();
    chunks.push(chunk);
  }
  for (let i = 0; i < 6; i++) {
    await null;
    tally();
  }
  for (let i = 0; i < 4; i++) {
    await new Promise((resolve) => process.nextTick(resolve));
    tally();
  }
  for (let i = 0; i < 4; i++) {
    await new Promise((resolve) => setImmediate(resolve));
    tally();
  }
  for (let i = 0; i < 2; i++) {
    await new Promise((resolve) => setTimeout(resolve, 0));
    tally();
  }
  return chunks.length;
}

// About 10 callbacks of one websocket message: an EventEmitter hands it to a writable, then
// awaits and one `setImmediate`, as `ws`'s data path does for each message.
async function wsEcho() {
  const events = new EventEmitter();
  const sinkStream = new Writable({
    write(_chunk, _encoding, done) {
      tally();
      process.nextTick(done);
    },
  });
  await new Promise((resolve) => {
    events.on('message', (data) => {
      tally();
      sinkStream.write(data, () => {
        tally();
        resolve();
      });
    });
    events.emit('message', MESSAGE);
  });
  for (let i = 0; i < 4; i++) {
    await null;
    tally();
  }
  await new Promise((resolve) => setImmediate(resolve));
  tally();
}

// The frames a request sends, as the view encodes them. Each send in `on` mode is
// preceded by its COST, the CPU the flow spent since its last send (ADR-0018 point 7(2)).
function framesFor(kind, id) {
  if (kind === 'http') {
    return [
      shim.encodeRespHead(id, 200, 'OK', ['content-type', 'text/plain']),
      shim.encodeRespBody(id, BODY),
      shim.encodeRespEnd(id),
    ];
  }
  return [shim.encodeWsMessage(id, false, MESSAGE)];
}

function send(accounting, id, frames) {
  for (const frame of frames) {
    if (accounting !== null) {
      const ns = accounting.take(id);
      if (ns > 0) sink += shim.encodeCost(id, ns).length;
    }
    sink += frame.length;
  }
}

async function request(accounting, kind, id) {
  const work = async () => {
    if (kind === 'http') await httpEcho();
    else await wsEcho();
    send(accounting, id, framesFor(kind, id));
    if (accounting !== null) {
      const ns = accounting.close(id);
      if (ns > 0) sink += shim.encodeCost(id, ns).length;
    }
    sink += shim.encodeDone(id, 0).length;
  };
  if (accounting === null) return work();
  accounting.open(id);
  return accounting.within(id, work);
}

async function runRequests(accounting, kind, count, concurrency) {
  let next = 0;
  const lane = async () => {
    while (next < count) {
      next += 1;
      await request(accounting, kind, (next % 1000000) + 1);
    }
  };
  await Promise.all(Array.from({ length: concurrency }, lane));
}

// CPU microseconds per request over one run, with accounting off (`null`) or on.
async function measure(kind, concurrency, count, accounted) {
  const accounting = accounted ? new Accounting(clock) : null;
  if (accounting !== null) accounting.start();
  const before = process.cpuUsage();
  await runRequests(accounting, kind, count, concurrency);
  const used = process.cpuUsage(before);
  if (accounting !== null) accounting.stop();
  return (used.user + used.system) / count;
}

const median = (values) => {
  const sorted = [...values].sort((a, b) => a - b);
  return sorted[Math.floor(sorted.length / 2)];
};

console.log(`node ${process.version}  shim ${shimPath}`);
console.log('workload  conc  callbacks/req  off us/req  on us/req  delta us  delta %');
for (const [kind, concurrency, count] of RUNS) {
  // Warm both modes, so the first measured run is not the cold one.
  await runRequests(null, kind, WARMUP, concurrency);
  await runRequests(new Accounting(clock), kind, WARMUP, concurrency);
  const off = [];
  const on = [];
  for (let rep = 0; rep < REPS; rep++) {
    off.push(await measure(kind, concurrency, count, false));
    on.push(await measure(kind, concurrency, count, true));
  }
  callbacks = 0;
  await runRequests(null, kind, 500, concurrency);
  const perRequest = (callbacks / 500).toFixed(1);
  const offMedian = median(off);
  const onMedian = median(on);
  const delta = onMedian - offMedian;
  const percent = ((delta / offMedian) * 100).toFixed(1);
  console.log(
    `${kind.padEnd(9)} ${String(concurrency).padStart(4)}  ${perRequest.padStart(12)}  ${offMedian.toFixed(1).padStart(10)}  ${onMedian.toFixed(1).padStart(9)}  ${delta.toFixed(1).padStart(8)}  ${percent.padStart(7)}%`,
  );
  console.log(`  reps off: ${off.map((v) => v.toFixed(1)).join(' ')}`);
  console.log(`  reps on:  ${on.map((v) => v.toFixed(1)).join(' ')}`);
}
// Keep the sink live, so no encoding is optimised away.
if (sink < 0) console.log(sink);
