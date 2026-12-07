#!/usr/bin/env bash
# class 4: the view process is killed with SIGSEGV from inside a loader
set -eu
. "$(dirname "$0")/rr-lib.sh"
write_home <<'TSX'
import { Welcome } from "../welcome/welcome";
export function meta() { return [{ title: "New React Router App" }]; }
export function loader() { process.kill(process.pid, "SIGSEGV"); return null; }
export default function Home() { return <Welcome />; }
TSX
EXTRA_CURLS=2 "$B/tools/case.sh" rr c4-segv "$FMT" / no
