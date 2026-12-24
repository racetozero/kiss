#!/bin/sh
# Times both file searches in turn and prints the best median of every round, in microseconds, and
# the peak memory in bytes. Run `run.sh` first: it builds the programs.
# Usage: sh oracle/filesearch/bench.sh [ROUNDS] [DIRECTORY]
set -eu
blood=$(cd "$(dirname "$0")/../.." && pwd)
rust="$blood/../target/oracle/release/kiss-oracle"
mine="$blood/build/oracle-files"
rounds=${1:-5}
directory=${2:-}
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

measure() {
    round=0
    while [ $round -lt "$rounds" ]; do
        /usr/bin/time -l "$rust" "$@" >>"$work/rust" 2>>"$work/rust"
        /usr/bin/time -l "$mine" "$@" >>"$work/blood" 2>>"$work/blood"
        round=$((round + 1))
    done
    echo "$*"
    for key in build_us three_queries_us prefix_queries_us walk_us 'peak memory footprint'; do
        old=$(awk -v key="$key" 'index($0, key) { v = ($1 == key) ? $2 : $1; if (!n++ || v < best) best = v } END { print best }' "$work/rust")
        new=$(awk -v key="$key" 'index($0, key) { v = ($1 == key) ? $2 : $1; if (!n++ || v < best) best = v } END { print best }' "$work/blood")
        [ -n "$old" ] && printf '  %-24s rust %12s  blood %12s\n' "$key" "$old" "$new"
    done
    rm "$work/rust" "$work/blood"
}

for count in 10000 100000 500000; do measure bench $count; done
if [ -n "$directory" ]; then measure walk-bench "$directory"; fi
