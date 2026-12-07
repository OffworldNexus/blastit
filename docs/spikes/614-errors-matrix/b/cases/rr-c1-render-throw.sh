#!/usr/bin/env bash
# class 1: a component throws while React Router renders it on the server
set -eu
. "$(dirname "$0")/rr-lib.sh"
write_home <<'TSX'
import { Welcome } from "../welcome/welcome";
export function meta() { return [{ title: "New React Router App" }]; }
export default function Home() { throw new Error("boom in component render"); }
TSX
"$B/tools/case.sh" rr c1-render-throw "$FMT" / "$BR"
