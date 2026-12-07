import type { HandleServerError } from '@sveltejs/kit';

// THROWAWAY EXPERIMENT (idea a): hand unexpected errors to the relay installed by vite.config.ts.
export const handleError: HandleServerError = ({ error }) => {
	(globalThis as { __relaySsrError?: (e: unknown) => void }).__relaySsrError?.(error);
	return { message: 'Internal Error' };
};
