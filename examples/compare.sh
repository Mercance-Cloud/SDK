#!/usr/bin/env bash
# Compare the Go and Rust bench services through graft-engine.
#
#   examples/compare.sh [runs] [what]
#
#   what: ping | spin?ms=20 | sleep?ms=20 | fib?n=30 | mix?n=50000000 | alloc?mb=64
#         (default fib?n=30; "work/" is added for everything except ping)
#
# Each request is sent on its own so every one is a fresh process (a cold start).
# Numbers come from the Server-Timing header graft-engine adds, in milliseconds:
#   queue    waiting in graft-engine's batch window
#   spawn    graft-engine starting the process (part of boot)
#   boot     from graft-engine asking for the process to the start of its main()
#   handler  the function itself, as the executable measured it
#   run      from graft-engine asking for the process until its answer arrived
#   total    graft-engine's whole view of the request
#   wall     what curl saw, including the network hop to graft-engine
set -euo pipefail

RUNS=${1:-20}
WHAT=${2:-fib?n=30}
BASE=${GRAFT_URL:-http://127.0.0.1:8080}
case "$WHAT" in ping*) SUFFIX=$WHAT ;; *) SUFFIX="work/$WHAT" ;; esac

measure() { # lang
  local lang=$1 i st
  for i in $(seq "$RUNS"); do
    st=$(curl -s -o /dev/null -D - -w 'wall;dur=%{time_total}\n' "$BASE/$lang/$SUFFIX" |
      tr -d '\r' | awk -F': ' 'tolower($1)=="server-timing"{print $2} /^wall;dur=/{w=$0} END{print "WALL " w}')
    echo "$st"
  done | awk -v lang="$lang" '
    function add(name, v) { n[name]++; s[name]+=v; if (!(name in mn) || v<mn[name]) mn[name]=v; if (v>mx[name]) mx[name]=v }
    /^WALL /   { split($2, a, "="); add("wall", a[2]*1000); next }
    {
      k = split($0, parts, ", ")
      for (j = 1; j <= k; j++) { split(parts[j], kv, ";dur="); add(kv[1], kv[2]) }
    }
    END {
      printf "%-4s", lang
      split("queue spawn boot handler run total wall", order, " ")
      for (j = 1; j <= 7; j++) { m = order[j]; if (n[m]) printf "  %s %7.2f / %7.2f / %7.2f", m, s[m]/n[m], mn[m], mx[m]; else printf "  %s     -" , m }
      printf "\n"
    }'
}

echo "$RUNS cold runs of /$SUFFIX   (each metric: avg / min / max ms)"
measure go
measure rs
