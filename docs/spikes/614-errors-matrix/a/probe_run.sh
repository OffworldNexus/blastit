. /tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-a/lib.sh
CAP=$S/tmp/probe.txt; : >$CAP
boot $S/php/probe 20300 pretty $S/tmp/probe.log; wait_up 20300; hit 20300 $CAP GET /; stop $CAP
