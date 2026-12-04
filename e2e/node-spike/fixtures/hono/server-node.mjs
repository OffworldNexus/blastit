// SPIKE (ADR-0018 S0), not shipped: Hono through `@hono/node-server`'s
// getRequestListener, the (req, res) form of the same app.
import { Hono } from 'hono';
import { getRequestListener } from '@hono/node-server';

const app = new Hono();
app.get('/hello', (c) => c.text('hello from hono via node-server'));

export const handler = getRequestListener(app.fetch);
