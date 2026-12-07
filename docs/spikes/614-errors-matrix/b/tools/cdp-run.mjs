// Headless Chrome driver over CDP (Node 26 built-in WebSocket, no deps).
// usage: node cdp-run.mjs --url URL --name NAME [--ready-ms 4000]
//                        [--await-file PATH] [--after-ms 6000] [--timeout-ms 60000]
// Launches its own Chrome (own profile, own debugging port, own process group),
// navigates, takes snapshot "before" (DOM text, overlay text, HTTP status of the
// document, console errors, exceptions, PNG). If --await-file is given it then
// polls until that file exists, waits --after-ms and takes snapshot "after".
// Prints JSON to stdout and writes it to <shots>/../captures/browser-NAME.json.
import { spawn } from 'node:child_process';
import { createServer } from 'node:net';
import { mkdtempSync, writeFileSync, existsSync, mkdirSync, readFileSync } from 'node:fs';
import { setTimeout as sleep } from 'node:timers/promises';
import { join, dirname } from 'node:path';

const SCRATCH = '/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b';
const args = Object.fromEntries(process.argv.slice(2).reduce((acc, a, i, arr) => {
  if (a.startsWith('--')) acc.push([a.slice(2), arr[i + 1] && !arr[i + 1].startsWith('--') ? arr[i + 1] : 'true']);
  return acc;
}, []));
const url = args.url;
const name = args.name || 'run';
const readyMs = Number(args['ready-ms'] ?? 4000);
const afterMs = Number(args['after-ms'] ?? 6000);
const awaitFile = args['await-file'];
const timeoutMs = Number(args['timeout-ms'] ?? 60000);
const shotsDir = join(SCRATCH, 'shots');
const capDir = join(SCRATCH, 'captures');
mkdirSync(shotsDir, { recursive: true });
mkdirSync(capDir, { recursive: true });

function freePort() {
  return new Promise((res, rej) => {
    const s = createServer();
    s.listen(0, '127.0.0.1', () => { const p = s.address().port; s.close(() => res(p)); });
    s.on('error', rej);
  });
}

const port = await freePort();
const profile = mkdtempSync(join(SCRATCH, 'chrome-profile-'));
const chrome = spawn('/usr/bin/google-chrome', [
  '--headless=new', '--no-sandbox', '--disable-gpu', '--no-first-run', '--no-default-browser-check',
  `--remote-debugging-port=${port}`, '--remote-allow-origins=*', `--user-data-dir=${profile}`,
  '--window-size=1200,800', 'about:blank',
], { detached: true, stdio: 'ignore' });

const killChrome = () => { try { process.kill(-chrome.pid, 'SIGKILL'); } catch {} };

let version;
for (let i = 0; i < 300; i++) {
  try { version = await (await fetch(`http://127.0.0.1:${port}/json/version`)).json(); break; }
  catch { await sleep(100); }
}
if (!version) { killChrome(); console.log(JSON.stringify({ error: 'chrome did not start' })); process.exit(2); }

let targets = await (await fetch(`http://127.0.0.1:${port}/json/list`)).json();
let page = targets.find((t) => t.type === 'page');
if (!page) {
  page = await (await fetch(`http://127.0.0.1:${port}/json/new?about:blank`, { method: 'PUT' })).json();
}

const ws = new WebSocket(page.webSocketDebuggerUrl);
await new Promise((res, rej) => { ws.onopen = res; ws.onerror = rej; });

let nextId = 0;
const pending = new Map();
const docResponses = [];
const consoleErrors = [];
const exceptions = [];
let mainFrameId = null;

ws.onmessage = (ev) => {
  const m = JSON.parse(ev.data);
  if (m.id && pending.has(m.id)) { pending.get(m.id)(m); pending.delete(m.id); return; }
  if (!m.method) return;
  const p = m.params;
  if (m.method === 'Page.frameNavigated' && !p.frame.parentId) mainFrameId = p.frame.id;
  if (m.method === 'Network.responseReceived' && p.type === 'Document') {
    docResponses.push({ url: p.response.url, status: p.response.status, mime: p.response.mimeType, frame: p.frameId });
  }
  if (m.method === 'Network.loadingFailed' && p.type === 'Document') {
    docResponses.push({ failed: p.errorText });
  }
  if (m.method === 'Runtime.exceptionThrown') {
    const d = p.exceptionDetails;
    exceptions.push({ text: d.text, desc: d.exception?.description?.split('\n').slice(0, 6).join('\n'), url: d.url, line: d.lineNumber });
  }
  if (m.method === 'Runtime.consoleAPICalled' && (p.type === 'error' || p.type === 'warning')) {
    consoleErrors.push({ type: p.type, text: p.args.map((a) => a.value ?? a.description ?? '').join(' ').slice(0, 800) });
  }
  if (m.method === 'Log.entryAdded' && (p.entry.level === 'error')) {
    consoleErrors.push({ type: 'log.' + p.entry.source, text: `${p.entry.text} ${p.entry.url ?? ''}`.slice(0, 800) });
  }
};

const send = (method, params = {}) => new Promise((res) => {
  const id = ++nextId;
  pending.set(id, res);
  ws.send(JSON.stringify({ id, method, params }));
});

await send('Page.enable');
await send('Runtime.enable');
await send('Network.enable');
await send('Log.enable');
await send('Emulation.setDeviceMetricsOverride', { width: 1200, height: 800, deviceScaleFactor: 1, mobile: false });

const expr = `(() => {
  const ov = document.querySelector('vite-error-overlay');
  const ovText = ov && ov.shadowRoot ? ov.shadowRoot.textContent.replace(/\\s+/g, ' ').trim() : null;
  const body = document.body ? document.body.innerText : '';
  return JSON.stringify({
    title: document.title,
    url: location.href,
    bodyText: body.replace(/\\s+/g, ' ').trim().slice(0, 1500),
    overlayPresent: !!ov,
    overlayText: ovText ? ovText.slice(0, 2000) : null,
    htmlLen: document.documentElement.outerHTML.length,
  });
})()`;

async function snapshot(label) {
  const r = await send('Runtime.evaluate', { expression: expr, returnByValue: true });
  let dom;
  try { dom = JSON.parse(r.result?.result?.value ?? '{}'); } catch { dom = { raw: r.result }; }
  const shot = await send('Page.captureScreenshot', { format: 'png' });
  const shotPath = join(shotsDir, `${name}-${label}.png`);
  writeFileSync(shotPath, Buffer.from(shot.result.data, 'base64'));
  return {
    label, ...dom, screenshot: shotPath,
    docResponses: docResponses.slice(),
    consoleErrors: consoleErrors.slice(),
    exceptions: exceptions.slice(),
  };
}

const out = { name, url, port: undefined, snapshots: [] };
await send('Page.navigate', { url });
await sleep(readyMs);
out.snapshots.push(await snapshot('before'));

// --await-file a,b,c : for each file in turn, wait until it exists, wait --after-ms,
// then take snapshot "afterN" (N = 1, 2, ...). The same page stays open throughout.
const awaitFiles = (awaitFile || '').split(',').filter(Boolean);
for (let i = 0; i < awaitFiles.length; i++) {
  const f = awaitFiles[i];
  const t0 = Date.now();
  while (!existsSync(f) && Date.now() - t0 < timeoutMs) await sleep(200);
  out.awaitFileSeen = (out.awaitFileSeen || []).concat([existsSync(f)]);
  await sleep(afterMs);
  // --reload: the developer presses reload (a fresh request). Used for server-side edits, which HMR does not replace.
  if (args.reload === 'true') { await send('Page.reload', { ignoreCache: true }); await sleep(3000); }
  // --poke PATH: the page itself requests PATH (same origin, so its HMR socket stays open) and we wait for the answer
  if (args.poke) {
    const pr = await send('Runtime.evaluate', { expression: `fetch(${JSON.stringify(args.poke)} + '?poke=${i}', { cache: 'no-store' }).then(r => r.status).catch(e => 'fetch-error ' + e)`, awaitPromise: true, returnByValue: true });
    out.pokes = (out.pokes || []).concat([{ label: `after${i + 1}`, status: pr.result?.result?.value }]);
    await sleep(3000);
  }
  out.snapshots.push(await snapshot(`after${i + 1}`));
}

const outPath = join(capDir, `browser-${name}.json`);
writeFileSync(outPath, JSON.stringify(out, null, 2));
ws.close();
killChrome();
console.log(JSON.stringify({ outPath, ...out }, null, 2));
