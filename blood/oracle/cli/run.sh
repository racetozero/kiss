#!/bin/sh
# Compares the command line of the Rust sources with clap, then the Blood one with both, and then
# with the real kiss binary.
# Usage: sh oracle/cli/run.sh [RANDOM_CASES] [SEED]    (from anywhere)
# KISS_BIN names the Rust binary; the default is the release build of the main checkout.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
blood=$(cd "$here/../.." && pwd)
root=$(cd "$blood/.." && pwd)
export CARGO_TARGET_DIR="$root/target/oracle"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

cargo build --release --quiet --manifest-path "$here/../kiss-rs/Cargo.toml"
(cd "$blood" && blood build oracle.cmdline.main -o build/oracle-cli >/dev/null)

python3 "$here/cases.py" "${1:-200000}" "${2:-1}" >"$work/cases"
"$CARGO_TARGET_DIR/release/kiss-oracle" check-args <"$work/cases"
"$CARGO_TARGET_DIR/release/kiss-oracle" args <"$work/cases" >"$work/rust"
KISS_ORACLE_CASES=1 "$blood/build/oracle-cli" <"$work/cases" >"$work/blood"
echo "parse cases: $(LC_ALL=C tr -cd '\000' <"$work/cases" | wc -c | tr -d ' ')"
if cmp -s "$work/rust" "$work/blood"; then echo "0 differences"; else
    diff "$work/rust" "$work/blood" | cat -v | head -40
    exit 1
fi

kiss=${KISS_BIN:-$root/target/release/kiss}
[ -x "$kiss" ] || { echo "no kiss binary at $kiss: set KISS_BIN"; exit 1; }
python3 "$here/terminal.py" "$kiss" "$blood/build/oracle-cli"
