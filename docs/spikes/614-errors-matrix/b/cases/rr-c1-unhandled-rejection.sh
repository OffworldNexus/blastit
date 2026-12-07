#!/usr/bin/env bash
# class 1: a rejected promise nobody awaits, inside a loader
set -eu
. "$(dirname "$0")/rr-lib.sh"
write_home <<'TSX'
import { Welcome } from "../welcome/welcome";
export function meta() { return [{ title: "New React Router App" }]; }
export function loader() { Promise.reject(new Error("unawaited rejection in loader")); return null; }
export default function Home() { return <Welcome />; }
TSX
"$B/tools/case.sh" rr c1-unhandled-rejection "$FMT" / "$BR"
