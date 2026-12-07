#!/usr/bin/env bash
# class 1: a deliberate 404 from a loader (throw new Response), the framework's own error page
set -eu
. "$(dirname "$0")/rr-lib.sh"
write_home <<'TSX'
import { Welcome } from "../welcome/welcome";
export function meta() { return [{ title: "New React Router App" }]; }
export function loader() { throw new Response("Deliberate 404 from loader", { status: 404 }); }
export default function Home() { return <Welcome />; }
TSX
"$B/tools/case.sh" rr c1-response-404 "$FMT" / "$BR"
