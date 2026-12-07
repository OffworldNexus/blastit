#!/usr/bin/env bash
# class 1: a POST to a route whose action throws (no browser: curl -X POST, as a form would send)
set -eu
. "$(dirname "$0")/rr-lib.sh"
write_home <<'TSX'
import { Welcome } from "../welcome/welcome";
export function meta() { return [{ title: "New React Router App" }]; }
export async function action() { throw new Error("boom in React Router action"); }
export default function Home() { return <Welcome />; }
TSX
PORT=8190; tag=rr-c1-action-throw
"$B/tools/start.sh" "$B/rr" "$tag" "$FMT" "$PORT" >/dev/null
for i in $(seq 1 300); do if (exec 3<>/dev/tcp/127.0.0.1/$PORT) 2>/dev/null; then break; fi; sleep 0.2; done
curl -s -i -X POST --max-time 150 -w '\n[curl-status=%{http_code} time=%{time_total}s]\n' "http://127.0.0.1:$PORT/?index" | head -c 1200 > "$B/captures/curl-$tag-$FMT.txt"
sed -n '1,8p' "$B/captures/curl-$tag-$FMT.txt" | cut -c1-200
"$B/tools/stop.sh" "$tag"
sed 's/\x1b\[[0-9;]*m//g' "$B/captures/terminal-$tag-$FMT.txt" | head -c 4000
