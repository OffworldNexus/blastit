// The HTTP app of the cost suites (ADR-0018 point 7, #220). Each route spins CPU where
// its case says, and answers with what it measured, so a case sets the COST the view
// sends beside the CPU the flow really spent. The clock is the shim's `threadCpuNs`, the
// one the bootstrap reads: the bootstrap is started with `--shim-fd=<n>`, and that is
// how this module loads the same addon, through the same descriptor.
import { once } from 'node:events';
import net from 'node:net';

const shimFd = process.argv.find((arg) => arg.startsWith('--shim-fd='))?.slice('--shim-fd='.length);
const holder = { exports: {} };
process.dlopen(holder, `/proc/self/fd/${shimFd}`);
const shim = holder.exports;

// A unix socket, relative to the view's working directory so its path stays short.
const SOCKET = 'cost.sock';

// Burns CPU on this thread until `ms` of it have passed, and returns what it measured.
function spin(ms) {
  const start = shim.threadCpuNs();
  while (shim.threadCpuNs() - start < ms * 1e6);
  return shim.threadCpuNs() - start;
}

// Made at startup, before any stream exists, so its callbacks have no flow
// (ADR-0018 point 7(1)). The accepted socket spins on each message and answers with
// the CPU it spun, so a request that waits for it can be checked against that CPU.
const server = net.createServer((conn) => {
  conn.on('data', () => conn.write(String(spin(40))));
});
server.listen(SOCKET);
await once(server, 'listening');
const startupClient = net.connect(SOCKET);
await once(startupClient, 'connect');

function answer(res, value) {
  res.setHeader('content-type', 'application/json');
  res.end(JSON.stringify(value));
}

// Waits for `wait`, then spins 40 ms inside the continuation and answers with that spin.
async function afterwards(res, wait) {
  await wait();
  answer(res, { spun: spin(40) });
}

// A net callback made in the flow: the connect event spins, and that flow is its owner.
function connectSpin(res) {
  const sock = net.connect(SOCKET);
  sock.on('connect', () => {
    const spun = spin(40);
    sock.destroy();
    answer(res, { spun });
  });
  sock.on('error', () => {
    res.statusCode = 500;
    res.end('connect failed');
  });
}

// Waits for the startup socket's answer, which that socket's callback spun for.
function unowned(res) {
  (async () => {
    startupClient.write('x');
    const [reply] = await once(startupClient, 'data');
    answer(res, { spun: Number(reply.toString()) });
  })();
}

export function handler(req, res) {
  const url = new URL(req.url, 'http://fixture.invalid');
  const ms = Number(url.searchParams.get('ms') ?? 50);
  switch (url.pathname) {
    case '/spin':
      return answer(res, { spun: spin(ms) });
    case '/quiet':
      return answer(res, { spun: 0 });
    case '/cont/await':
      return void afterwards(res, () => Promise.resolve());
    case '/cont/timeout':
      return void afterwards(res, () => new Promise((done) => setTimeout(done, 1)));
    case '/cont/immediate':
      return void afterwards(res, () => new Promise((done) => setImmediate(done)));
    case '/cont/tick':
      return void afterwards(res, () => new Promise((done) => process.nextTick(done)));
    case '/cont/net':
      return connectSpin(res);
    case '/unowned':
      return unowned(res);
    case '/silent-burn':
      // Burns CPU and never answers: its CPU is its own, and it has sent nothing to pay.
      spin(ms);
      return;
    case '/spin-then-end':
      return answer(res, { spun: spin(20) });
    case '/part-then-spin':
      // The head and a first body chunk go out, then the handler burns CPU and never ends.
      res.write('part');
      spin(20);
      return;
    case '/fail':
      // A body chunk goes out, the CPU is spent, then the handler throws: RESP_ABORT.
      res.write('a');
      spin(20);
      throw new Error('boom');
    case '/late':
      // Answers 40 ms later, after the case has cancelled the stream: its CPU is late.
      setTimeout(() => {
        spin(60);
        res.end('late');
      }, 40);
      return;
    case '/late-head':
      // Writes its head 40 ms later, after the case has cancelled the stream: a late head
      // must send nothing, not RESP_HEAD and not a COST.
      setTimeout(() => {
        res.writeHead(200);
        res.end('late');
      }, 40);
      return;
    default:
      res.statusCode = 404;
      res.end('no such route');
  }
}
