#!/usr/bin/env bash
# shared header for the React Router cases. Sourced, not run.
# Each case: reset rr (Blastfile = entrypoint vite + view), write the case's files, run case.sh.
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
FMT=${1:-pretty}; BR=yes; [ "$FMT" = json ] && BR=no
"$B/tools/reset.sh" rr vite >/dev/null
# write_home <body-file>: replaces app/routes/home.tsx with the given content on stdin
write_home() { cat > "$B/rr/app/routes/home.tsx"; }
