default:
    @just --list

# Format all tracked files through prek.
fmt:
    @prek run --all-files

# Test the Rust SDK, shared protocol, mock provider, and RPC transport.
sdk-test:
    @cargo test -p kiss-agent-sdk --features "mock rpc"

# Build and test the Python 3.11+ PyO3 package in its managed environment.
sdk-test-python:
    @cd crates/kiss-py && uv venv --python 3.12 .venv >/dev/null && uv pip install --python .venv maturin pytest pytest-asyncio >/dev/null && .venv/bin/maturin develop -q && .venv/bin/pytest -q

# Build the N-API package and run its suite in Node and Bun.
sdk-test-node:
    @cd crates/kiss-node && npm install --silent && npm run build && npm test && bun test test/end-to-end.test.cjs && npm run test:deno

# Build the browser WASM package and execute it in Deno against WebSocket RPC.
sdk-test-wasm:
    @cd crates/kiss-wasm && wasm-pack build --target web --out-dir pkg && deno test --allow-net --allow-read test/client_test.ts

# Verify every SDK surface end to end.
sdk-test-all: sdk-test sdk-test-python sdk-test-node sdk-test-wasm

# Run native SDK/RPC and browser WASM benchmarks alongside the core suite.
bench:
    @cargo build --release -p kiss
    @python3 scripts/benchmark_kiss_harness.py --json target/harness-benchmark.json
    @uv run --no-project python scripts/benchmark_kiss_session_memory.py --updates 10 --text-kind words --json target/session-memory-benchmark.json
    @cargo nextest run --workspace --release --run-ignored only --no-capture -E 'test(~benchmark_performance_)'
    @cargo nextest run -p kiss-agent-sdk --features 'mock rpc' --release --run-ignored only --no-capture -E 'test(~benchmark_performance_)'
    @cd crates/kiss-core-wasm && wasm-pack build --target web --release && deno test --allow-read test/performance_test.ts && node test/size.mjs && node test/wasm_memory.mjs

# Check first paint and input while model discovery is stalled.
latency-check:
    @cargo build -p kiss
    @uv run --no-project python scripts/check_interactive_latency.py --binary target/debug/kiss

# Compare one and ten idle terminals for one minute per workload.
bench-idle baseline candidate:
    @uv run --no-project python scripts/benchmark_kiss_idle.py --baseline {{baseline}} --candidate {{candidate}} --json target/idle-benchmark.json

# Measure long-session RSS and growth from local shell results.
bench-session-memory:
    @cargo build --release -p kiss
    @uv run --no-project python scripts/benchmark_kiss_session_memory.py --updates 10 --text-kind words --json target/session-memory-benchmark.json

# Test the cross-platform PGO build and benchmark helpers.
pgo-test:
    @python3 scripts/test_pgo.py

# Build one native PGO release binary.
pgo-build target="":
    @python3 scripts/build_kiss_pgo.py --target-dir target/kiss-pgo {{ if target == "" { "" } else { "--target=" + target } }}

# Build matched ordinary and PGO binaries, then compare held-out workloads.
pgo-bench target="":
    @python3 scripts/build_kiss_pgo.py --baseline-and-pgo --target-dir target/kiss-pgo {{ if target == "" { "" } else { "--target=" + target } }}
    @python3 scripts/benchmark_kiss_pgo.py --target-dir target/kiss-pgo {{ if target == "" { "" } else { "--target=" + target } }} --json target/kiss-pgo/results.json

# Run every release gate and build one native archive without publishing.
release-check version target="":
    @scripts/release.sh check "{{ version }}" "{{ target }}"

# Check, confirm, tag, and publish a release from a clean main branch.
release version target="":
    @scripts/release.sh release "{{ version }}" "{{ target }}"

# Check, lint and test the Blood implementation.
blood-test:
    @cd blood && blood pkg fetch && blood check && blood lint && blood test --timeout 120

# Feed damaged and extreme input to the Blood implementation.
blood-fuzz seed="1" count="1000":
    @cd blood && blood build oracle.fuzz.main -o build/fuzz && blood build kiss.main -o build/kiss
    @python3 blood/oracle/fuzz/fuzz.py blood/build/fuzz --seed {{ seed }} --count {{ count }}
    @python3 blood/oracle/fuzz/programs.py blood/build/kiss --seed {{ seed }}

# Build one release archive of the Blood implementation and install it into a temporary home.
blood-archive target="":
    @python3 scripts/build_kiss_blood.py --check-install {{ if target == "" { "" } else { "--target=" + target } }}

# Collect the static libraries for the musl archive of this processor, then build it. Run it on Linux.
blood-archive-musl:
    @docker run --rm -v "$PWD":/src alpine:3.22 sh /src/blood/scripts/musl_sysroot.sh /src/target/musl-sysroot
    @python3 scripts/build_kiss_blood.py --check-install --target "$(uname -m)-unknown-linux-musl" --musl-sysroot target/musl-sysroot
