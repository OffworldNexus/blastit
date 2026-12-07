#!/usr/bin/env bash
# class 4: a loader never resolves; how long the client waits and what it gets (curl only)
set -eu
. "$(dirname "$0")/rr-lib.sh"
write_home <<'TSX'
import { Welcome } from "../welcome/welcome";
export function meta() { return [{ title: "New React Router App" }]; }
export function loader() { return new Promise(() => {}); }
export default function Home() { return <Welcome />; }
TSX
"$B/tools/case.sh" rr c4-hang "$FMT" / no
