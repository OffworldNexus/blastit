// SPIKE (ADR-0018 S0 pass 3), not shipped: the pool the `/db` route uses. The view
// loads this module at startup (startVite), so its connection is made before any
// request and outside every flow.
import pg from 'pg';

export const pool = new pg.Pool({ connectionString: process.env.DATABASE_URL, max: 4 });
