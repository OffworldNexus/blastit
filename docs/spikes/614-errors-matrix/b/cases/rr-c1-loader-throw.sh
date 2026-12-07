#!/usr/bin/env bash
# class 1: a React Router loader throws (route rendered with SSR)
set -eu
. "$(dirname "$0")/rr-lib.sh"
write_home <<'TSX'
import { Welcome } from "../welcome/welcome";
export function meta() { return [{ title: "New React Router App" }]; }
export function loader() { throw new Error("boom in React Router loader"); }
export default function Home() { return <Welcome />; }
TSX
"$B/tools/case.sh" rr c1-loader-throw "$FMT" / "$BR"
