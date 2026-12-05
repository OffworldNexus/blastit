export async function POST({ request }) {
	return new Response(`echo:${await request.text()}`, { headers: { 'content-type': 'text/plain' } });
}
