#!/bin/sh
# Compares the Blood file search with the real file_search.rs: `@` prefixes, random trees with
# ignore files, and any real directories given.
# Usage: sh oracle/filesearch/run.sh [TREES] [SEED] [DIRECTORY...]    (from anywhere)
set -eu
here=$(cd "$(dirname "$0")" && pwd)
blood=$(cd "$here/../.." && pwd)
root=$(cd "$blood/.." && pwd)
export CARGO_TARGET_DIR="$root/target/oracle"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
trees=${1:-300}
seed=${2:-1}
[ $# -gt 2 ] && shift 2 || set --

cargo build --release --quiet --manifest-path "$here/../kiss-rs/Cargo.toml"
(cd "$blood" && blood build oracle.files.main -o build/oracle-files >/dev/null)
rust="$CARGO_TARGET_DIR/release/kiss-oracle"
mine="$blood/build/oracle-files"

python3 "$here/prefixes.py" >"$work/prefixes"
"$rust" query <"$work/prefixes" >"$work/rust"
"$mine" query <"$work/prefixes" >"$work/blood"
echo "prefix cases: $(wc -l <"$work/prefixes" | tr -d ' ')"
diff "$work/rust" "$work/blood" | head -20
cmp -s "$work/rust" "$work/blood" && echo "0 differences" || exit 1

for directory in "$@"; do
    "$rust" walk "$directory" >"$work/rust"
    "$mine" walk "$directory" >"$work/blood"
    echo "$directory: $(wc -l <"$work/rust" | tr -d ' ') entries"
    cmp -s "$work/rust" "$work/blood" && echo "0 differences" || { diff "$work/rust" "$work/blood" | head -20; exit 1; }
done

python3 "$here/trees.py" "$rust" "$mine" "$trees" "$seed"
