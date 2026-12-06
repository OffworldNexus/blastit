// Per-flow CPU accounting for a Node view (ADR-0018 point 7, #220).
//
// A flow is one stream's work: the frames the scheduler sent for it, and every promise,
// timer, `nextTick` and libuv callback created while that work runs. Each slice of the
// thread's CPU lands in the flow the thread was running for, and a send to the client
// carries that flow's CPU since its last send as a `COST` (`take`). The thread clock is
// read only when the running flow changes (`#switch`), at a send, and at a close: a
// callback of the flow that runs right after another of the same flow reads nothing.
//
// A callback with no flow is UNOWNED. It is never guessed into one: a socket or timer
// made at startup, before any stream exists, has no flow, and neither has a callback
// whose stream is already closed. Their CPU is kept in `unowned`, which belongs to the
// view and not to any client (the view's budget, ADR-0018 point 7).
//
// The module reads no environment and no global. The clock is passed in by the
// constructor (the bootstrap passes the shim's `threadCpuNs`), so the view, its tests and
// the overhead bench drive the same code. Node's `async_hooks` and `AsyncLocalStorage`
// are the only dependencies. There is no `init` hook of our own: `AsyncLocalStorage`
// carries the flow to each resource, and the hook here only reads `getStore()` in
// `before` and restores the previous flow in `after`.

import { AsyncLocalStorage, createHook } from 'node:async_hooks';

export class Accounting {
  #clock;
  #als = new AsyncLocalStorage();
  #hook = null;
  // Stream id -> flow `{ pending, closed }`, for the streams still open.
  #flows = new Map();
  // The flow the thread runs for now; `null` is unowned.
  #current = null;
  // The clock at the last read: the next slice starts here.
  #mark = 0;
  // The flow each open callback and `within` restores when it returns.
  #stack = [];
  #unowned = 0;

  /** `clock()` returns the calling thread's CPU time in nanoseconds, as a Number. */
  constructor(clock) {
    this.#clock = clock;
  }

  /** Switches on the hook: from now on each callback runs as the flow it was created in. */
  start() {
    if (this.#hook !== null) return;
    this.#mark = this.#clock();
    this.#hook = createHook({
      before: () => this.#enter(this.#als.getStore()),
      after: () => this.#leave(),
    });
    this.#hook.enable();
  }

  /** Switches the hook off and forgets every flow. Used by the overhead bench only. */
  stop() {
    if (this.#hook === null) return;
    this.#hook.disable();
    this.#hook = null;
    this.#flows.clear();
    this.#stack = [];
    this.#current = null;
  }

  /** Opens stream `id`'s flow. Called once, for a request's `REQ_HEAD` or a websocket's `WS_CONNECT`. */
  open(id) {
    if (this.#flows.has(id)) throw new Error(`the scheduler opened stream ${id} twice; this is a Blastit bug`);
    this.#flows.set(id, { pending: 0, closed: false });
  }

  /**
   * Runs `fn` as work of stream `id`: the synchronous part is charged to its flow, and
   * so is every promise, timer and callback `fn` creates. An id with no open flow runs
   * unowned, under a null store, so no flow leaks into what it creates. Returns what
   * `fn` returns.
   */
  within(id, fn) {
    const flow = this.#flows.get(id) ?? null;
    try {
      this.#stack.push(this.#current);
      this.#switch(flow);
      return this.#als.run(flow, fn);
    } finally {
      this.#leave();
    }
  }

  /**
   * The CPU stream `id` spent since its last send, in nanoseconds. It is reset, so the
   * next send carries only what comes after. A stream with no open flow reads `0`.
   */
  take(id) {
    const flow = this.#flows.get(id);
    if (flow === undefined) return 0;
    if (flow === this.#current) this.#read();
    const ns = flow.pending;
    flow.pending = 0;
    return ns;
  }

  /**
   * Ends stream `id`: returns the CPU it spent since its last send, for the `COST` that
   * goes before its `DONE` (ADR-0018 point 7(2)), and closes the flow. CPU its callbacks
   * spend after this is unowned. Closing a stream twice is harmless.
   */
  close(id) {
    const ns = this.take(id);
    const flow = this.#flows.get(id);
    if (flow !== undefined) {
      flow.closed = true;
      this.#flows.delete(id);
    }
    return ns;
  }

  /** The CPU no flow owns so far, in nanoseconds. */
  get unowned() {
    return this.#unowned;
  }

  #enter(store) {
    this.#stack.push(this.#current);
    this.#switch(store);
  }

  #leave() {
    if (this.#stack.length > 0) this.#switch(this.#stack.pop());
  }

  // Makes `next` the running flow. A closed flow, or no flow, is unowned. The clock is
  // read only when the flow really changes.
  #switch(next) {
    const to = next && !next.closed ? next : null;
    if (to === this.#current) return;
    this.#read();
    this.#current = to;
  }

  // Charges the slice since the last read to the running flow, or to the unowned pool.
  #read() {
    const now = this.#clock();
    const ns = now - this.#mark;
    this.#mark = now;
    const flow = this.#current;
    if (flow === null || flow.closed) this.#unowned += ns;
    else flow.pending += ns;
  }
}
