#!/bin/sh
# Compares the Blood `ai` package with the Rust crate on generated cases.
#
#   blood/oracle/ai_check.sh WORK_DIR [SEED] [STREAM_CASES] [TEXT_CASES]
#
# WORK_DIR gets the two programs, the cases and both outputs. Set CARGO_TARGET_DIR to keep the
# Rust build elsewhere. An empty diff for each mode means parity.
#
# To compare two other programs, such as two versions of the Rust one, set AI_RUST and AI_BLOOD to
# them. Then nothing is built.
set -eu
work=$1
seed=${2:-1}
here=$(cd "$(dirname "$0")" && pwd)
mkdir -p "$work"
work=$(cd "$work" && pwd)
rm -rf "$work/cases"
python3 "$here/ai_cases.py" "$work/cases" "$seed" "${3:-1500}" "${4:-20000}"
if [ -z "${AI_RUST:-}" ]; then
    target=${CARGO_TARGET_DIR:-$here/rust-ai/target}
    (cd "$here/rust-ai" && CARGO_TARGET_DIR="$target" cargo build --release --quiet)
    AI_RUST=$target/release/ai-oracle
fi
if [ -z "${AI_BLOOD:-}" ]; then
    AI_BLOOD=$work/ai-cases
    (cd "$here/.." && blood build oracle.ai.main -o "$AI_BLOOD" >/dev/null)
fi

failed=0
check() {
    mode=$1
    file=$2
    home=$3
    shift 3
    for side in rust blood; do
        program=$AI_RUST
        [ "$side" = blood ] && program=$AI_BLOOD
        env -i PATH=/usr/bin:/bin TMPDIR="${TMPDIR:-/tmp}" HOME="$work/cases/$home-$side" "$@" \
            "$program" "$mode" "$work/cases/$file" >"$work/$mode-$home.$side.raw" 2>"$work/$mode-$home.$side.err" || {
            echo "$side $mode failed: $(head -c 300 "$work/$mode-$home.$side.err")"
            failed=1
        }
        python3 "$here/ai_normalize.py" "$mode" <"$work/$mode-$home.$side.raw" >"$work/$mode-$home.$side"
    done
    if cmp -s "$work/$mode-$home.rust" "$work/$mode-$home.blood"; then
        echo "ok   $mode ($home): $(wc -l <"$work/$mode-$home.rust" | tr -d ' ') equal lines"
    else
        echo "DIFF $mode ($home): diff $work/$mode-$home.rust $work/$mode-$home.blood"
        failed=1
    fi
}

check models - home ZETA_KEY=k OPENAI_API_KEY=k CLOUDFLARE_ACCOUNT_ID=acc DATABRICKS_HOST=https://w.example/ GOOGLE_CLOUD_LOCATION=global
check models - empty
check patterns patterns.tsv home OPENAI_API_KEY=k
check texts texts.bin empty
check streams streams.jsonl home
check rest rest.jsonl home GOOGLE_CLOUD_PROJECT=p GOOGLE_CLOUD_LOCATION=l
check bedrock bedrock.jsonl home AWS_ACCESS_KEY_ID=AKID AWS_SECRET_ACCESS_KEY=secret AWS_EC2_METADATA_DISABLED=true
check sockets sockets.jsonl home
check accounts - empty
check signin signin.jsonl empty
"$AI_RUST" proofs "$work/signin-empty.blood.raw"
check external external empty

# These servers need TLS or HTTP/2, so the Rust program plays them and runs either program.
served() {
    mode=$1
    file=$2
    for side in rust blood; do
        program=$AI_RUST
        [ "$side" = blood ] && program=$AI_BLOOD
        "$AI_RUST" "$mode" $file "$program" >"$work/$mode.$side.raw" || failed=1
        python3 "$here/ai_normalize.py" "$mode" <"$work/$mode.$side.raw" >"$work/$mode.$side"
    done
    if cmp -s "$work/$mode.rust" "$work/$mode.blood"; then
        echo "ok   $mode: $(wc -l <"$work/$mode.rust" | tr -d ' ') equal lines"
    else
        echo "DIFF $mode: diff $work/$mode.rust $work/$mode.blood"
        failed=1
    fi
}

served host-flows "$work/cases/hosts.jsonl"
served cursor-runs "$work/cases/cursor.jsonl"
served matrix ""

for script in ai_aws_credentials ai_credentials; do
    for side in rust blood; do
        program=$AI_RUST
        [ "$side" = blood ] && program=$AI_BLOOD
        python3 "$here/$script.py" "$program" >"$work/$script.$side"
    done
    if cmp -s "$work/$script.rust" "$work/$script.blood"; then
        echo "ok   $script: $(grep -c '^==' "$work/$script.rust") equal setups"
    else
        echo "DIFF $script: diff $work/$script.rust $work/$script.blood"
        failed=1
    fi
done
exit $failed
