// SPIKE (ADR-0018 S0 pass 3), not shipped: which async primitives keep a stream's
// flow. Every row is measured inside a real request: `created_in` is the flow the
// callback was created in, `observed_in` is the flow it ran in. The pool is made
// at startup, before any request, so its socket is created outside any flow.
import fs from 'node:fs';
import net from 'node:net';
import { EventEmitter } from 'node:events';
import { readFile } from 'node:fs/promises';
import { Readable, Writable } from 'node:stream';
import { pipeline } from 'node:stream/promises';
import pg from 'pg';

const als = globalThis[Symbol.for('blastit.spike.als')];
const databaseUrl = process.env.DATABASE_URL;
const socketPath = `${new URL(databaseUrl).searchParams.get('host')}/.s.PGSQL.5432`;
const here = () => String(als.getStore()?.id ?? 'none');
const self = new URL(import.meta.url).pathname;

const pool = new pg.Pool({ connectionString: databaseUrl, max: 2 });
// A connection made before any request, outside every flow.
await pool.query('select 1');

export async function handler(req, res) {
  const me = here();
  const rows = [];
  const row = async (primitive, run, note) => {
    const observed = await run();
    rows.push({ primitive, created_in: me, observed_in: observed, follows_creation: observed === me, note });
  };

  await row('await (promise continuation)', async () => {
    await null;
    return here();
  }, 'a promise created in the flow');
  await row('setTimeout', () => new Promise((resolve) => setTimeout(() => resolve(here()), 5)), '');
  await row('setImmediate', () => new Promise((resolve) => setImmediate(() => resolve(here()))), '');
  await row('process.nextTick', () => new Promise((resolve) => process.nextTick(() => resolve(here()))), '');
  await row('queueMicrotask', () => new Promise((resolve) => queueMicrotask(() => resolve(here()))), '');
  await row('fs.promises.readFile (await)', async () => {
    await readFile(self);
    return here();
  }, 'threadpool completion, resumed by the promise');
  await row('fs.readFile (callback)', () => new Promise((resolve) => fs.readFile(self, () => resolve(here()))), '');
  await row('stream.pipeline (Writable.write)', async () => {
    let seen = 'none';
    await pipeline(Readable.from(['x']), new Writable({
      write(_chunk, _encoding, callback) {
        seen = here();
        callback();
      },
    }));
    return seen;
  }, 'the stream machinery is made in the flow');
  await row('EventEmitter, emitted in the same flow', () => new Promise((resolve) => {
    const emitter = new EventEmitter();
    emitter.on('go', () => resolve(here()));
    emitter.emit('go');
  }), 'a listener made and emitted in one flow');
  await row('EventEmitter, emitted from a timer of the flow', () => new Promise((resolve) => {
    const emitter = new EventEmitter();
    emitter.on('go', () => resolve(here()));
    setTimeout(() => emitter.emit('go'), 1);
  }), '');
  await row('EventEmitter, listener made in this flow, emitted in another', () => new Promise((resolve) => {
    const emitter = new EventEmitter();
    emitter.on('go', () => resolve(here()));
    als.run({ id: 'other-flow', pending: 0, closed: false }, () => setTimeout(() => emitter.emit('go'), 1));
  }), 'an EventEmitter carries no context: the listener runs in the emitter caller');
  await row('pool.query (await), connection made at startup', async () => {
    await pool.query('select 1');
    return here();
  }, 'the promise belongs to the flow that asked');
  await row('pool.query (callback), connection made at startup', () => new Promise((resolve) => {
    pool.query('select 1', () => resolve(here()));
  }), 'the socket that answers was made outside any flow');
  await row('net.connect (AF_UNIX), made in the flow', () => new Promise((resolve) => {
    const socket = net.connect(socketPath, () => {
      socket.end();
      resolve(here());
    });
  }), '');
  await row('new pg.Client, made in the flow', async () => {
    const client = new pg.Client({ connectionString: databaseUrl });
    await client.connect();
    const rowsOut = await client.query('select 1');
    await client.end();
    return rowsOut.rowCount === 1 ? here() : 'bad-row-count';
  }, 'a connection made in the flow');

  res.setHeader('content-type', 'application/json');
  res.end(JSON.stringify({ flow: me, node: process.version, rows }));
}
