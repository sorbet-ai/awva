#!/usr/bin/env bash
# SPDX-FileCopyrightText: 2026 Sorbet AI
# SPDX-License-Identifier: Apache-2.0
#
# Job "rust": the engines in Rust on their own (docs/rust.md), with the pinned toolchain
# (rust-toolchain.toml): rustfmt, clippy (the PC's crates, and each engine as a board module),
# their tests, and each engine built as the board's static library (thumbv7em-none-eabi), as an
# embedded host builds it. (The C++ side builds and tests them through CMake: ci test.)
# Usage: ci/rust.sh        JOBS: cargo's parallel jobs (default: the CPU count)
set -euo pipefail
cd "$(dirname "$0")/../rust"
jobs="${JOBS:-$( (nproc || sysctl -n hw.ncpu) 2> /dev/null || echo 4)}"
command -v rustup > /dev/null || { echo "ci/rust.sh: no rustup on the PATH (rustup.rs)" >&2; exit 127; }
rustup toolchain install # (the pinned one, its components and the board's target)
cargo --version
python3 ../ci/changes_test.py
cargo fmt --check
cargo clippy --workspace --locked --offline -j "$jobs" -- -D warnings
cargo test --workspace --exclude awva-rs --features awva-component/pc --locked --offline -j "$jobs"
# the examples, run as a stranger runs them (only the public API): a golden vector's package read
out="$(cargo run -q -p awva-package --example inspect --locked --offline -j "$jobs" -- ../component/tests/packages/good.awvapkg)"
echo "$out"
grep -qx "image armv7em-fpv5-d16-softfp: armv7em fpv5-d16 softfp, 96 bytes, 10 relocations; needs stack 1200, hot 1000, stream 2000, bulk 3000" <<< "$out"
if cargo run -q -p awva-package --example inspect --locked --offline -j "$jobs" -- ../component/tests/packages/table_crc.awvapkg 2> /dev/null; then
  echo "ci/rust.sh: the inspect example took a package with a bad section table" >&2
  exit 1
fi
# the example in Rust, a crate of its own (examples/mpe_file: ci test builds and runs it)
cargo fmt --check --manifest-path ../examples/mpe_file/Cargo.toml
cargo clippy --manifest-path ../examples/mpe_file/Cargo.toml --locked --offline -j "$jobs" -- -D warnings
for d in engines/*/; do
  e="awva-$(basename "$d")"
  cargo clippy -p "$e" --features module --target thumbv7em-none-eabi --locked --offline -j "$jobs" -- -D warnings
  cargo rustc -p "$e" --release --features module --target thumbv7em-none-eabi --crate-type staticlib --locked --offline -j "$jobs"
done
# the master effects as the firmware links them
cargo clippy -p awva-fx --features board --target thumbv7em-none-eabi --locked --offline -j "$jobs" -- -D warnings
cargo rustc -p awva-fx --release --features board --target thumbv7em-none-eabi --crate-type staticlib --locked --offline -j "$jobs"
echo "ci/rust.sh: the engines and the effects in Rust are clean, their tests pass, their board libraries build"
