#!/usr/bin/env bash
# class 6: an outbound fetch from a loader to a local port nothing listens on (no egress grant)
set -eu
. "$(dirname "$0")/rr-lib.sh"
write_home <<'TSX'
import { Welcome } from "../welcome/welcome";
export function meta() { return [{ title: "New React Router App" }]; }
export async function loader() { const r = await fetch("http://127.0.0.1:8999/"); return { status: r.status }; }
export default function Home() { return <Welcome />; }
TSX
"$B/tools/case.sh" rr c6-egress "$FMT" / "$BR"
