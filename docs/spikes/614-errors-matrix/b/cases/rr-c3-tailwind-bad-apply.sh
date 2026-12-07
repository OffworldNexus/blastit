#!/usr/bin/env bash
# class 3: a Tailwind rule that names a utility that does not exist (@apply) in the CSS the root imports
set -eu
. "$(dirname "$0")/rr-lib.sh"
{ printf '%s\n' '.broken-test { @apply no-such-utility-xyz; }'; cat "$B/pristine/rr/app/app.css"; } > "$B/rr/app/app.css"
"$B/tools/case.sh" rr c3-tailwind-bad-apply "$FMT" / "$BR"
