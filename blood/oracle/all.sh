#!/bin/sh
# Builds the Rust side of every oracle, or runs every oracle that needs no program of its own.
#
#   sh blood/oracle/all.sh build                  the Rust programs, which may need the network
#   sh blood/oracle/all.sh run WORK_DIR [SEED]    prints one line for each group of cases
#
# All Rust programs share CARGO_TARGET_DIR (default: target/oracles). The oracles of whole programs,
# `kiss/run.py`, `modes/run.py` and `interactive/run.py`, take the two programs as arguments and are
# not part of this. See the head of each script for what it compares.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$root/target/oracles}"
names="rust-agent rust-ai rust-coding rust-diagrams rust-engines rust-mcp rust-sdk rust-session rust-tui rust-workflow kiss-rs rust-parts"

case "${1:-}" in
build)
    for name in $names; do
        echo "building $name"
        cargo build --release --quiet --manifest-path "$here/$name/Cargo.toml"
    done
    ;;
run)
    [ $# -ge 2 ] || { echo "WORK_DIR is missing. Usage: all.sh run WORK_DIR [SEED]" >&2; exit 2; }
    mkdir -p "$2"
    work=$(cd "$2" && pwd)
    seed=${3:-1}
    bin=$CARGO_TARGET_DIR/release
    failed=0
    try() {
        name=$1
        shift
        echo "== $name"
        "$@" || failed=1
    }
    cd "$root/blood"
    try agent sh oracle/agent_check.sh "$work/agent" "$seed" 400 8000 --engines
    try ai sh oracle/ai_check.sh "$work/ai" "$seed" 1500 20000
    try coding sh oracle/coding_check.sh "$work/coding" "$seed" 1
    try session sh oracle/session_check.sh "$work/session" "$seed" 60
    try mcp sh oracle/mcp_check.sh "$work/mcp"
    try tui env TUI_ORACLE_DIR="$work/tui" sh oracle/tui.sh
    blood build oracle.sdk.main -o "$work/sdk-cases" >/dev/null
    try sdk python3 oracle/sdk_check.py "$bin/sdk-oracle" "$work/sdk-cases" "$seed" 20000
    blood build oracle.parts.main -o "$work/parts-cases" >/dev/null
    try parts python3 oracle/parts/run.py "$bin/parts-oracle" "$work/parts-cases" --seed "$seed"
    exit $failed
    ;;
*)
    sed -n '2,10p' "$0"
    exit 2
    ;;
esac
