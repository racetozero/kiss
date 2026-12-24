#!/bin/sh
# Compares the Blood engines with the Rust crates. Run it from `blood/`:
#
#   sh oracle/engines/compare.sh WORK_DIR KIND...
#
# WORK_DIR keeps the requests, both answers and the Rust build. The script prints the number of
# requests for each kind and stops at the first kind whose answers differ.
set -eu
work=$1
shift
mkdir -p "$work"
CARGO_TARGET_DIR="$work/target" cargo build --release --offline --quiet \
    --manifest-path oracle/rust-engines/Cargo.toml
blood build oracle.engines.main -o "$work/engines" >"$work/build.log" 2>&1 || {
    cat "$work/build.log"
    exit 1
}
rust="$work/target/release/engines-oracle"
for kind in "$@"; do
    "$rust" gen "$kind" >"$work/$kind.jsonl"
    "$rust" <"$work/$kind.jsonl" >"$work/$kind.rust"
    "$work/engines" <"$work/$kind.jsonl" >"$work/$kind.blood"
    cmp "$work/$kind.rust" "$work/$kind.blood"
    echo "$kind: $(wc -l <"$work/$kind.jsonl") requests, no differences"
done
