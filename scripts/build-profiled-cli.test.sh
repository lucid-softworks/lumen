#!/usr/bin/env bash
set -euo pipefail
dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
mkdir -p "$tmp/bin" "$tmp/markers"
unset RUSTFLAGS CARGO_ENCODED_RUSTFLAGS

cat >"$tmp/bin/rustc" <<'RUSTC'
#!/usr/bin/env bash
printf 'rustc test fixture\nhost: x86_64-unknown-linux-gnu\n'
RUSTC
cat >"$tmp/bin/llvm-profdata" <<'LLVM'
#!/usr/bin/env bash
printf 'reserved\n' >>"$PGO_MARKERS/tool-runs"
# Stop before fixture generation or compilation; this test covers reservation only.
exit 97
LLVM
chmod +x "$tmp/bin/rustc" "$tmp/bin/llvm-profdata"
export PATH="$tmp/bin:$PATH"
export LLVM_PROFDATA="$tmp/bin/llvm-profdata"
export PGO_MARKERS="$tmp/markers"

output="$tmp/nested path/profiles"
run_build() {
  bash "$dir/build-profiled-cli.sh" --portable "$output" >"$1" 2>&1
}

run_build "$tmp/first.log" &
first=$!
run_build "$tmp/second.log" &
second=$!
first_status=0
second_status=0
wait "$first" || first_status=$?
wait "$second" || second_status=$?

case "$first_status,$second_status" in
  1,97|97,1) ;;
  *)
    echo "Expected one reservation and one rejection, got $first_status,$second_status" >&2
    cat "$tmp/first.log" "$tmp/second.log" >&2
    exit 1 ;;
esac
grep -q 'refusing to mix profiles' "$tmp/first.log" "$tmp/second.log"
grep -qx reserved "$PGO_MARKERS/tool-runs"
test "$(wc -l <"$PGO_MARKERS/tool-runs")" -eq 1
test -d "$output/raw"
grep -qx 'features=default' "$output/config.txt"

printf 'leave unchanged\n' >"$output/sentinel"
repeat_status=0
run_build "$tmp/repeat.log" || repeat_status=$?
test "$repeat_status" -eq 1
grep -q 'refusing to mix profiles' "$tmp/repeat.log"
grep -qx 'leave unchanged' "$output/sentinel"
test "$(wc -l <"$PGO_MARKERS/tool-runs")" -eq 1
printf 'PASS: exclusive reservation and unchanged existing output\n'

# Exercise release fixture generation against the actual benchmarks, then add
# another workload and confirm it cannot mask a missing baseline workload.
cd "$tmp"
mkdir -p crates/lumen/benches
bench=crates/lumen/benches/engine.rs
cp "$dir/../$bench" "$bench"
export LUMEN_PGO_DIR="$tmp/fixtures"
node "$dir/pgo/prepare-training.mjs"
node fixtures/training/engine.js >engine.out
grep -q '^SLICE_NON_ASCII ' engine.out

printf '\nconst EXTRA_1: &str = "6 * 7";\n' >>"$bench"
node "$dir/pgo/prepare-training.mjs"
node fixtures/training/engine.js >engine.out
grep -qx 'EXTRA_1 42' engine.out

sed 's/const SORT_OPS:/const ANOTHER:/' "$bench" >renamed.rs
mv renamed.rs "$bench"
if node "$dir/pgo/prepare-training.mjs" 2>missing.log; then
  echo 'Expected fixture generation to reject a missing workload' >&2
  exit 1
fi
grep -q 'Missing engine workloads: SORT_OPS' missing.log
printf 'PASS: PGO training accepts new workloads and detects missing ones\n'

# Both halves of the CI build must independently reject wrong output.
echo '{"entries":["engine.js"]}' >fixtures/training-manifest.json
echo 'console.log("expected")' >fixtures/training/engine.js
node "$dir/pgo/train.mjs" --control-only "$(command -v node)"
node "$dir/pgo/train.mjs" "$(command -v node)" --profile-only
node -e 'if (require("./fixtures/training-results.json").results.length !== 3) process.exit(1)'
printf '#!/usr/bin/env bash\necho wrong\n' >"$tmp/bin/wrong"
chmod +x "$tmp/bin/wrong"
if node "$dir/pgo/train.mjs" --control-only "$tmp/bin/wrong" 2>control.log; then exit 1; fi
grep -q 'baseline mismatch' control.log
if node "$dir/pgo/train.mjs" "$tmp/bin/wrong" --profile-only 2>profile.log; then exit 1; fi
grep -q 'instrumented output mismatch' profile.log
printf 'PASS: independent control and profile validation\n'
