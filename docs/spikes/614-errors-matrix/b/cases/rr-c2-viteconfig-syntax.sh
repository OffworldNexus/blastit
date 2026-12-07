#!/usr/bin/env bash
# class 2: vite.config.ts has a syntax error
set -eu
. "$(dirname "$0")/rr-lib.sh"
printf 'export default {\n' > "$B/rr/vite.config.ts"
"$B/tools/case.sh" rr c2-viteconfig-syntax "$FMT" / "$BR"
