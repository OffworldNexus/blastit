#!/usr/bin/env bash
# class 2: a server-only module imported by a loader has a syntax error, present at first boot
set -eu
. "$(dirname "$0")/rr-lib.sh"
printf '%s\n' 'export const value = ;' > "$B/rr/app/server-bad.ts"
write_home <<'TSX'
import { Welcome } from "../welcome/welcome";
import { value } from "../server-bad";
export function meta() { return [{ title: "New React Router App" }]; }
export function loader() { return { value }; }
export default function Home() { return <Welcome />; }
TSX
"$B/tools/case.sh" rr c2-server-syntax-first "$FMT" / "$BR"
