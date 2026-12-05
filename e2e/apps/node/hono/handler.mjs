// The Hono fixture: a fetch object (`export default app`), which the bootstrap
// serves through `app.fetch(Request)`. No build step: the file is its own entry.
import { Hono } from 'hono';

const app = new Hono();

app.get('/hello', (c) => c.text('hello from hono'));
app.post('/echo', async (c) => c.text(`echo:${await c.req.text()}`));
// 2 MiB: twice the initial window, so the response only completes through WINDOW.
app.get('/big', () => new Response(new Uint8Array(2 * 1024 * 1024).fill(0x61), {
  headers: { 'content-type': 'application/octet-stream' }
}));
// A handler that throws: the client gets a 500 with no detail.
app.get('/boom', () => {
  throw new Error('internal detail that must not reach the client');
});
// ADR-0018 F1: a view starts in the project root.
app.get('/cwd', (c) => c.text(process.cwd()));
// The swapped environment: no `BLASTIT_*` or `NODE_*` name reaches the application.
app.get('/env', (c) =>
  c.json(Object.keys(process.env).filter((key) => key.startsWith('BLASTIT_') || key.startsWith('NODE_')))
);

// The view's process id: the reload legs read it to tell a restarted view from a refreshed one.
app.get('/pid', (c) => c.text(String(process.pid)));

export default app;
