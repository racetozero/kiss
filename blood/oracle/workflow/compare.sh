#!/bin/sh
# Runs the fixed cases and RANDOM_COUNT random ones through both implementations.
# Usage: sh compare.sh [RANDOM_COUNT] [SEED]
# Leaves cases, rust.txt and blood.txt in $OUT (default: a new temporary directory).
set -eu
here=$(cd "$(dirname "$0")" && pwd)
out=${OUT:-$(mktemp -d)}
mkdir -p "$out"
cargo build --quiet --release --manifest-path "$here/../rust-workflow/Cargo.toml"
(cd "$here/../.." && blood build oracle.workflow.main -o "$out/blood-oracle" >/dev/null)
rust="$here/../rust-workflow/target/release/workflow-oracle"
python3 "$here/cases.py" "${1:-0}" "${2:-1}" >"$out/cases"
"$rust" <"$out/cases" >"$out/rust.txt"
"$out/blood-oracle" <"$out/cases" >"$out/blood.txt"
"$rust" mapping >"$out/rust-case.txt"
"$out/blood-oracle" mapping >"$out/blood-case.txt"
python3 "$here/differences.py" "$out/rust.txt" "$out/blood.txt"
cmp "$out/rust-case.txt" "$out/blood-case.txt" && echo "case mapping: equal"
