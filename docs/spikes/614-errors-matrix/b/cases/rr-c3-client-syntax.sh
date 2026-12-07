#!/usr/bin/env bash
# class 3: a route component has a syntax error (client and SSR both compile it)
set -eu
. "$(dirname "$0")/rr-lib.sh"
write_home <<'TSX'
import { Welcome } from "../welcome/welcome";
const x = ;
export function meta() { return [{ title: "New React Router App" }]; }
export default function Home() { return <Welcome />; }
TSX
"$B/tools/case.sh" rr c3-client-syntax "$FMT" / "$BR"
