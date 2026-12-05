// SPIKE (ADR-0018 S0), not shipped.
export function GET() {
	return new Response('hello from sveltekit', { headers: { 'content-type': 'text/plain' } });
}
