// The Vite-mode app: the entry is loaded through Vite's module graph, and `lib/hot.js`
// is a module of that graph, so an edit to it reaches Vite's HMR socket (ADR-0018 point 6).
// `/pid` is the view's process id: a leg reads it to tell a view that kept running from one
// that was replaced.
import { HOT } from './lib/hot.js';

export default {
  fetch: (req) => {
    if (new URL(req.url, 'http://fixture.invalid').pathname === '/pid') {
      return new Response(String(process.pid));
    }
    return new Response(HOT, { headers: { 'content-type': 'text/plain' } });
  },
};
