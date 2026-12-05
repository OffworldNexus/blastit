// SPIKE (ADR-0018 S0), not shipped: Hono as a plain fetch object. The bootstrap
// serves `default` (no `handler` export) through `app.fetch(Request)`.
import { Hono } from 'hono';
import { envReport } from './envreport.mjs';

const app = new Hono();

app.get('/hello', (c) => c.text('hello from hono'));
app.post('/echo', async (c) => c.text(`echo:${await c.req.text()}`));
app.get('/env', (c) => c.json(envReport()));
// 2 MiB: twice the initial window, so the response only completes through WINDOW.
app.get('/big', () => new Response(new Uint8Array(2 * 1024 * 1024).fill(0x61), {
  headers: { 'content-type': 'application/octet-stream' }
}));

export default app;
