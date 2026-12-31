#!/usr/bin/env bash
# Build the Linux x86-64 CLI with compiler PGO from generated workloads.
# Usage: bash scripts/build-profiled-cli.sh [--portable] [new-output-directory]
# Requires Node and llvm-profdata from the compiler's llvm-tools-preview component.
set -euo pipefail
pgo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$pgo_root"
pgo_target="$(rustc -vV | sed -n 's/^host: //p')"
if [[ "$pgo_target" != x86_64-unknown-linux-gnu ]]; then
  echo 'This measured build recipe currently supports x86_64-unknown-linux-gnu.' >&2
  exit 1
fi
if [[ -n "${RUSTFLAGS:-}" || -n "${CARGO_ENCODED_RUSTFLAGS:-}" ]]; then
  echo 'Run with RUSTFLAGS and CARGO_ENCODED_RUSTFLAGS unset.' >&2
  exit 1
fi
# Train the actual CLI defaults. Keep the package build portable across x86-64 CPUs.
unset LUMEN_TIER LUMEN_TIER_THRESHOLD
pgo_flags='-Ctarget-cpu=native'
mode=both
case ${1:-} in
  # The release matrix checks both binaries independently against Node.
  --ci-control|--ci-profile) mode=${1#--ci-}; pgo_flags=''; shift ;;
  --portable) pgo_flags=''; shift ;;
  --local-tooling) shift ;; # Original spelling, now the default.
  -*) echo "Unknown option: $1" >&2; exit 2 ;;
esac
if (( $# > 1 )); then
  echo 'Expected at most one output directory.' >&2
  exit 2
fi
command -v node >/dev/null
pgo_profdata="${LLVM_PROFDATA:-$(rustc --print sysroot)/lib/rustlib/$pgo_target/bin/llvm-profdata}"
if [[ ! -x "$pgo_profdata" ]]; then
  echo 'Install llvm-tools-preview for this Rust toolchain, or set LLVM_PROFDATA to a matching llvm-profdata.' >&2
  exit 1
fi
# Only parent creation is recursive. Reserve the output root in one mkdir call.
pgo_directory="$(node --input-type=module - "${1:-target/profiled-cli}" <<'JS'
import { mkdirSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
const directory = resolve(process.argv[2]);
mkdirSync(dirname(directory), { recursive: true });
try {
  mkdirSync(directory);
} catch (error) {
  if (error.code !== 'EEXIST') throw error;
  console.error('Choose a new output directory; refusing to mix profiles in ' + directory);
  process.exit(1);
}
console.log(directory);
JS
)"
mkdir -- "$pgo_directory/raw"
export LUMEN_PGO_DIR="$pgo_directory"
export CARGO_TARGET_DIR="$pgo_directory/build"
printf 'features=default\ntier=default\nflags=%q\n' "$pgo_flags" > "$pgo_directory/config.txt"
rustc -vV > "$pgo_directory/rustc.txt"
"$pgo_profdata" --version > "$pgo_directory/llvm-profdata.txt"
node scripts/pgo/prepare-training.mjs
if [[ $mode != profile ]]; then
  printf 'Building unprofiled control in %s\n' "$pgo_directory"
  CARGO_ENCODED_RUSTFLAGS="$pgo_flags" \
    cargo build --locked --release --target="$pgo_target" -p lumen-cli > "$pgo_directory/control-build.log" 2>&1 || {
    cat "$pgo_directory/control-build.log" >&2
    exit 1
  }
  cp "$CARGO_TARGET_DIR/$pgo_target/release/lumen-cli" "$pgo_directory/lumen-baseline"
  if [[ $mode == control ]]; then
    node scripts/pgo/train.mjs --control-only "$pgo_directory/lumen-baseline"
    exit 0
  fi
fi
if [[ -n "$pgo_flags" ]]; then
  pgo_flags+=$'\x1f'
fi
printf 'Building instrumented CLI\n'
CARGO_ENCODED_RUSTFLAGS="${pgo_flags}-Cprofile-generate=$pgo_directory/raw" \
  cargo build --locked --release --target="$pgo_target" -p lumen-cli > "$pgo_directory/generate-build.log" 2>&1 || {
  cat "$pgo_directory/generate-build.log" >&2
  exit 1
}
cp "$CARGO_TARGET_DIR/$pgo_target/release/lumen-cli" "$pgo_directory/lumen-instrumented"
control="$pgo_directory/lumen-baseline"
if [[ $mode == profile ]]; then control=--profile-only; fi
node scripts/pgo/train.mjs "$pgo_directory/lumen-instrumented" "$control"
"$pgo_profdata" merge -o "$pgo_directory/merged.profdata" "$pgo_directory/raw"
"$pgo_profdata" show "$pgo_directory/merged.profdata" > "$pgo_directory/profile-summary.txt"
printf 'Building profile-optimized CLI\n'
CARGO_ENCODED_RUSTFLAGS="${pgo_flags}-Cprofile-use=$pgo_directory/merged.profdata"$'\x1f''-Cllvm-args=-pgo-warn-missing-function' \
  cargo build --locked --release --target="$pgo_target" -p lumen-cli > "$pgo_directory/use-build.log" 2>&1 || {
  cat "$pgo_directory/use-build.log" >&2
  exit 1
}
node --input-type=module - "$pgo_directory/use-build.log" <<'JS'
import fs from 'node:fs';
import assert from 'node:assert/strict';
assert(!/profile data may be out of date|profile.*mismatch|no profile data available|function control flow change|LLVM Profile Error/i.test(fs.readFileSync(process.argv[2],'utf8')),'PGO profile mismatch; inspect use-build.log');
JS
cp "$CARGO_TARGET_DIR/$pgo_target/release/lumen-cli" "$pgo_directory/lumen-cli"
printf 'Profiled CLI: %s\n' "$pgo_directory/lumen-cli"
if [[ $mode == both ]]; then printf 'Control CLI: %s\n' "$control"; fi
