import { HOT_VERSION } from '$lib/hot.js';

export function GET() {
	return new Response(HOT_VERSION, { headers: { 'content-type': 'text/plain' } });
}
