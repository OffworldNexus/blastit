// SPIKE (ADR-0018 S0), not shipped.
import { envReport } from '$lib/envreport.js';

export function GET() {
	return Response.json(envReport());
}
