export function GET() {
	return new Response('hello from sveltekit', { headers: { 'content-type': 'text/plain' } });
}
