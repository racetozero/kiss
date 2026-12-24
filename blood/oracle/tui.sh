#!/bin/sh
# Compare blood/tui with the Rust crate kiss-tui. Run from blood/: sh oracle/tui.sh [GROUP...]
# Every group prints its number of cases and of differing output lines, which must be 0.
set -eu
work=${TUI_ORACLE_DIR:-build/tui-oracle}
target=${CARGO_TARGET_DIR:-$work/target}
mkdir -p "$work"
CARGO_TARGET_DIR=$target cargo build --quiet --release --manifest-path oracle/rust-tui/Cargo.toml
blood build oracle.tui.main -o "$work/blood-tui"
python3 oracle/tui_cases.py "$work/cases" $(ls ../*.md ../docs/*.md ../crates/*/*.md 2>/dev/null) > /dev/null
[ $# -gt 0 ] || set -- chars width wrap keys spec fuzzy editor select frames events markdown link
failed=0
for group in "$@"; do
    input=$work/cases/$group
    [ "$group" = chars ] && input=/dev/null
    "$target/release/tui-oracle" "$group" < "$input" > "$work/$group.rust"
    "$work/blood-tui" "$group" < "$input" > "$work/$group.blood" || true
    differing=$(diff "$work/$group.rust" "$work/$group.blood" | grep -c '^[<>]' || true)
    echo "$group: $(wc -l < "$input" | tr -d ' ') cases, $differing differing lines"
    [ "$differing" = 0 ] || failed=1
done
exit $failed
