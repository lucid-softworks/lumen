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
run() {
  local rc=0
  bash "$dir/build-profiled-cli.sh" --portable "$output" >"$1" 2>&1 || rc=$?
  printf '%s\n' "$rc" >"$2"
}

run "$tmp/first.log" "$tmp/first.status" &
first=$!
run "$tmp/second.log" "$tmp/second.status" &
second=$!
wait "$first"
wait "$second"

sort -n "$tmp/first.status" "$tmp/second.status" >"$tmp/status"
diff -u <(printf '1\n97\n') "$tmp/status"
grep -q 'refusing to mix profiles' "$tmp/first.log" "$tmp/second.log"
grep -qx reserved "$PGO_MARKERS/tool-runs"
test "$(wc -l <"$PGO_MARKERS/tool-runs")" -eq 1
test -d "$output/raw"
grep -qx 'features=default' "$output/config.txt"

printf 'leave unchanged\n' >"$output/sentinel"
run "$tmp/repeat.log" "$tmp/repeat.status"
grep -qx 1 "$tmp/repeat.status"
grep -q 'refusing to mix profiles' "$tmp/repeat.log"
grep -qx 'leave unchanged' "$output/sentinel"
test "$(wc -l <"$PGO_MARKERS/tool-runs")" -eq 1
printf 'PASS: exclusive reservation and unchanged existing output\n'
