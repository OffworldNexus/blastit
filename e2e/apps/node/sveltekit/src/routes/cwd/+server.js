// ADR-0018 F1: a view starts in the project root, where svelte.config.js lives.
export function GET() {
	return new Response(process.cwd(), { headers: { 'content-type': 'text/plain' } });
}
