// SvelteKit built with adapter-node: `npm run build` writes `build/handler.js`, which
// the view serves as `handler(req, res)`.
import adapter from '@sveltejs/adapter-node';

/** @type {import('@sveltejs/kit').Config} */
export default {
  kit: {
    adapter: adapter()
  }
};
