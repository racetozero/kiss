#!/bin/sh
# Runs whole sessions in the Rust crate and in the Blood package against one scripted provider, and
# compares the events, the session files, the changed files and the requests.
#
#   sh blood/oracle/session_check.sh WORK_DIR [SEED] [COUNT]
#
# COUNT is the number of random scenarios beside the fixed ones. Set CARGO_TARGET_DIR to keep the
# Rust build elsewhere. HOME of both programs is an empty directory in WORK_DIR.
set -eu
seed=${2:-1}
count=${3:-60}
here=$(cd "$(dirname "$0")" && pwd)
mkdir -p "$1"
work=$(cd "$1" && pwd -P)
target=${CARGO_TARGET_DIR:-$here/rust-session/target}
rm -rf "$work/rust" "$work/blood" "$work/home"
mkdir -p "$work/home"
python3 "$here/session_cases.py" cases "$work" "$seed" "$count"
(cd "$here/rust-session" && CARGO_TARGET_DIR="$target" cargo build --release --quiet)
(cd "$here/.." && blood build oracle.session.main -o "$work/session-cases" >/dev/null)

for name in rust blood; do
    side=$work/$name
    mkdir -p "$side/files"
    python3 "$here/session_cases.py" trees "$work/cases.jsonl" "$side/files"
    python3 "$here/session_cases.py" serve "$work/cases.jsonl" "$side/requests.jsonl" "$side/port" &
    server=$!
    while [ ! -s "$side/port" ]; do sleep 0.1; done
    program=$target/release/session-oracle
    [ "$name" = blood ] && program=$work/session-cases
    code=0
    # The alarm ends a program that does not end itself.
    env -i PATH=/usr/bin:/bin TMPDIR="${TMPDIR:-/tmp}" HOME="$work/home" \
        perl -e 'alarm 600; exec @ARGV' "$program" "$work/cases.jsonl" "$side/files" "$(cat "$side/port")" >"$side/stdout" 2>"$side/stderr" || code=$?
    kill "$server"
    [ "$code" = 0 ] || echo "$name ended with $code: $(tail -3 "$side/stderr")"
    python3 "$here/session_normal.py" "$side" "$work/cases.jsonl" "$work/$name.txt"
done
if cmp -s "$work/rust.txt" "$work/blood.txt"; then
    echo "ok   sessions: $(head -1 "$work/rust.txt"), $(wc -l <"$work/rust.txt" | tr -d ' ') equal lines"
else
    diff "$work/rust.txt" "$work/blood.txt" >"$work/diff" || true
    echo "DIFF sessions: $(grep -c '^[<>]' "$work/diff") lines, see $work/diff"
    exit 1
fi
