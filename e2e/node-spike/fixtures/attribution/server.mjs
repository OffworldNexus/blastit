// SPIKE (ADR-0018 pass 4), not shipped: the two-flow attribution test. `/spin` burns
// 50 ms of thread CPU inside its handler; `/echo` does a little work. Each handler
// reports its own thread-CPU delta, the truth, through the bootstrap's spike clock.
// Nothing in a handler yields, so no other flow runs during its delta.
const cpu = globalThis[Symbol.for('blastit.spike.cpu')];

export function handler(req, res) {
  const path = new URL(req.url, 'http://spike').pathname;
  const t0 = cpu();
  if (path === '/spin') {
    while (cpu() - t0 < 50e6) {
      // busy: the handler is the only thing running on this thread
    }
  } else {
    let sum = 0;
    for (let i = 0; i < 1000; i += 1) sum += i;
    if (sum < 0) res.statusCode = 500;
  }
  const truth = cpu() - t0;
  res.setHeader('content-type', 'application/json');
  res.end(JSON.stringify({ truth }));
}
