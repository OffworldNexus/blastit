// SPIKE (ADR-0018 S0 pass 3), not shipped: one query per request through the pool.
import { pool } from '$lib/db.js';

export async function GET() {
	const result = await pool.query('select 1 as one');
	return new Response(String(result.rows[0].one), { headers: { 'content-type': 'text/plain' } });
}
