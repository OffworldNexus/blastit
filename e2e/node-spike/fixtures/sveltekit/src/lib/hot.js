// SPIKE (ADR-0018 S0), not shipped: the module the dev scenario changes. It accepts
// its own updates, so a change is Vite's `update` message, not a full reload.
export const hot = 'hot';

if (import.meta.hot) {
	import.meta.hot.accept();
}
