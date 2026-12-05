// The view's process id: the test reads it to tell a refreshed view from a restarted one.
export function GET() {
	return new Response(String(process.pid), { headers: { 'content-type': 'text/plain' } });
}
