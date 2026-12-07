#!/usr/bin/env bash
# class 1: console.error() inside a loader, page still renders
set -eu
. "$(dirname "$0")/rr-lib.sh"
write_home <<'TSX'
import { Welcome } from "../welcome/welcome";
export function meta() { return [{ title: "New React Router App" }]; }
export function loader() { console.error("handled error, logged by the app"); return { ok: true }; }
export default function Home() { return <Welcome />; }
TSX
"$B/tools/case.sh" rr c1-console-error "$FMT" / "$BR"
