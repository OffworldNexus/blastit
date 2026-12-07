import { sveltekit } from '@sveltejs/kit/vite';
import { defineConfig } from 'vite';

// THROWAWAY EXPERIMENT (idea a), scratch app only: relay an SSR error to the browser
// overlay through Vite's own HMR channel. __SEND__ is replaced per variant.
const relay = {
	name: 'blastit-experiment-relay',
	configureServer(server) {
		globalThis.__relaySsrError = (error) => {
			const raw = String(error?.stack ?? error);
			console.log('[relay] raw stack line 2:', raw.split('\n')[1]);
			server.ssrFixStacktrace?.(error);
			console.log('[relay] after ssrFixStacktrace line 2:', String(error?.stack ?? '').split('\n')[1]);
			const at = String(error?.stack ?? '').match(/(src\/[^\s()]+\.(?:ts|js|svelte)):(\d+):(\d+)/);
			const file = at ? process.cwd() + '/' + at[1] : undefined;
			const err = {
				message: error.message,
				stack: String(error?.stack ?? ''),
				plugin: 'blastit-experiment-relay',
				id: file,
				loc: file ? { file, line: Number(at[2]), column: Number(at[3]) } : undefined,
			};
			console.log('[relay] sending', JSON.stringify({ message: err.message, loc: err.loc }));
			__SEND__;
		};
	},
};

export default defineConfig({ plugins: [sveltekit(), relay] });
