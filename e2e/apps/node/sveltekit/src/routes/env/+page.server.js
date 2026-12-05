import { readFileSync } from 'node:fs';

// A page Vite renders: the view's environment and /proc/self/environ, as the
// application sees them. The test fails if a Blastit variable or a credential
// the test set on `blastit dev` shows up here.
export function load() {
	return {
		env: Object.entries(process.env).map(([key, value]) => `${key}=${value}`),
		proc: readFileSync('/proc/self/environ', 'utf8').split('\0').filter(Boolean)
	};
}
