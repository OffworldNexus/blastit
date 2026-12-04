// SPIKE (ADR-0018 S0), not shipped: SvelteKit built with adapter-node, whose
// `build/handler.js` the bootstrap serves as `handler(req, res)`.
import adapter from '@sveltejs/adapter-node';

/** @type {import('@sveltejs/kit').Config} */
export default {
  kit: {
    adapter: adapter()
  }
};
