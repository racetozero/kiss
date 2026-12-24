#!/bin/sh
# Compares the Blood `agent` package with the Rust crate on generated cases.
#
#   blood/oracle/agent_check.sh WORK_DIR [SEED] [CONVERSATIONS] [TEXTS] [--engines]
#
# WORK_DIR gets the two programs, the cases and both outputs. Set CARGO_TARGET_DIR to keep the
# Rust build elsewhere. An empty diff for each mode means parity. `--engines` adds the cases that
# need the packages `schema` and `textdiff`.
set -eu
work=$1
here=$(cd "$(dirname "$0")" && pwd)
mkdir -p "$work"
work=$(cd "$work" && pwd)
target=${CARGO_TARGET_DIR:-$here/rust-agent/target}
rm -rf "$work/cases"
python3 "$here/agent_cases.py" "$work/cases" "${2:-1}" "${3:-400}" "${4:-8000}" ${5:-}
(cd "$here/rust-agent" && CARGO_TARGET_DIR="$target" cargo build --release --quiet)
(cd "$here/.." && blood build oracle.agent.main -o "$work/agent-cases" >/dev/null)

# Times are the only other thing that differs between two runs of one program.
clean() {
    sed -E -e 's/"timestamp":[0-9]{13}/"timestamp":NOW/g' -e 's/after [0-9]+\.[0-9] seconds, but/after T seconds, but/'
}

failed=0
check() {
    mode=$1
    for side in rust blood; do
        program=$target/release/agent-oracle
        [ "$side" = blood ] && program=$work/agent-cases
        # Both use the same paths, because some tool results show them.
        rm -rf "$work/root" "$work/tmp"
        mkdir -p "$work/root/home" "$work/tmp"
        env -i PATH=/usr/bin:/bin TMPDIR="$work/tmp/" HOME="$work/root/home" \
            "$program" "$mode" "$work/cases/$mode.jsonl" "$work/root" >"$work/$mode.$side.raw" 2>"$work/$mode.$side.err" || {
            echo "$side $mode failed: $(head -c 300 "$work/$mode.$side.err")"
            failed=1
        }
        clean <"$work/$mode.$side.raw" >"$work/$mode.$side"
        # A failed command names its output file only in the text, so the file stays.
        echo "output files left: $(ls "$work/tmp" | wc -l | tr -d ' ')" >>"$work/$mode.$side"
    done
    if cmp -s "$work/$mode.rust" "$work/$mode.blood"; then
        echo "ok   $mode: $(wc -l <"$work/$mode.rust" | tr -d ' ') equal lines"
    else
        echo "DIFF $mode: diff $work/$mode.rust $work/$mode.blood"
        failed=1
    fi
}

for mode in specs messages convert texts loop tools; do check "$mode"; done
exit $failed
