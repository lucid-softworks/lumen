#!/usr/bin/env bash
# Train the standalone std-only shell independently of the external score suite.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
host=$(rustc -vV | sed -n 's/^host: //p')
profdata=${LLVM_PROFDATA:-"$(rustc --print sysroot)/lib/rustlib/$host/bin/llvm-profdata"}
if [[ ! -x "$profdata" ]]; then
    echo 'Install llvm-tools-preview or set LLVM_PROFDATA to the matching llvm-profdata executable.' >&2
    exit 1
fi
out=${1:-target/profiled-engine}
mkdir -p "$out"
out=$(cd "$out" && pwd)
raw=$(mktemp -d "$out/raw.XXXXXXXX")
# Keep host build scripts out of the profile. Parallel codegen saves time in
# the instrumented stage. The final binary uses the workspace release profile.
build=(cargo build --locked --release -p lumen --bin lumen --target "$host")
CARGO_TARGET_DIR="$out/train" CARGO_PROFILE_RELEASE_LTO=false \
    CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16 RUSTFLAGS="-Cprofile-generate=$raw" "${build[@]}"
train="$out/train/$host/release/lumen"
export LLVM_PROFILE_FILE="$raw/%p-%m.profraw"
for workload in crates/lumen/benches/{jit_hot_paths,jit_names_calls,jit_regions,call_dispatch,numeric_loops}.js; do
    "$train" "$workload"
done
LUMEN_PGO_DIR="$out" node scripts/pgo/prepare-training.mjs
"$train" "$out/training/engine.js"
"$profdata" merge "$raw" -o "$raw/lumen.profdata"
CARGO_TARGET_DIR="$out/use" RUSTFLAGS="-Cprofile-use=$raw/lumen.profdata" "${build[@]}"
cp "$out/use/$host/release/lumen" "$out/lumen"
printf 'Built %s\n' "$out/lumen"
