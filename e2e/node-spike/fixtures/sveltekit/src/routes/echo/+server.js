// SPIKE (ADR-0018 S0), not shipped.
export async function POST({ request }) {
	return new Response(`echo:${await request.text()}`, { headers: { 'content-type': 'text/plain' } });
}
