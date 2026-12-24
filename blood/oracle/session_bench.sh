#!/bin/sh
# Measures one long session in both builds: wall time, processor time and peak memory. Run
# session_check.sh with the same WORK_DIR first, because it builds the programs.
#
#   sh blood/oracle/session_bench.sh WORK_DIR HISTORY TURNS
#
# The session starts with HISTORY messages of 2 KiB, and one prompt then calls a tool TURNS times.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
work=$(cd "$1" && pwd -P)
target=${CARGO_TARGET_DIR:-$here/rust-session/target}
bench=$work/bench
rm -rf "$bench"
mkdir -p "$bench/home"
python3 "$here/session_cases.py" bench "$bench" "$2" "$3"
for round in 1 2 3; do
    for name in rust blood; do
        side=$bench/$name-$round
        mkdir -p "$side/files"
        python3 "$here/session_cases.py" trees "$bench/cases.jsonl" "$side/files"
        python3 "$here/session_cases.py" serve "$bench/cases.jsonl" /dev/null "$side/port" &
        server=$!
        while [ ! -s "$side/port" ]; do sleep 0.1; done
        program=$target/release/session-oracle
        [ "$name" = blood ] && program=$work/session-cases
        env -i PATH=/usr/bin:/bin TMPDIR="${TMPDIR:-/tmp}" HOME="$bench/home" /usr/bin/time -l \
            perl -e 'alarm 300; exec @ARGV' "$program" "$bench/cases.jsonl" "$side/files" "$(cat "$side/port")" >"$side/stdout" 2>"$side/stderr"
        kill "$server"
        awk -v name="$name" '/ real /{ t = $1 " s wall, " $3 " s user, " $5 " s system" } /peak memory footprint/{ printf "%-5s %s, %.1f MiB peak\n", name, t, $1 / 1048576 }' "$side/stderr"
        rm -rf "$side"
    done
done
