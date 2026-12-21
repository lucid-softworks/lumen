#!/usr/bin/env bash
set -euo pipefail

dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
asset=lumen-cli-x86_64-unknown-linux-gnu
mkdir "$tmp/tools"

# Fixtures and curl stand-in. No remote binaries, network or user profile involved.
cat >"$tmp/$asset" <<'BINARY'
#!/usr/bin/env bash
printf 'yes\n' >"$TEST_EXECUTED"
BINARY
cp "$tmp/$asset" "$tmp/changed"
printf '# different bytes\n' >>"$tmp/changed"
(
  cd "$tmp"
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$asset" > SHA256SUMS
  else
    shasum -a 256 "$asset" > SHA256SUMS
  fi
)
cat "$tmp/SHA256SUMS" "$tmp/SHA256SUMS" >"$tmp/duplicate"
sed 's/^[0-9a-f]* /bad /' "$tmp/SHA256SUMS" >"$tmp/malformed"
sed "s/$asset/another-asset/" "$tmp/SHA256SUMS" >"$tmp/wrong-asset"
cat >"$tmp/tools/uname" <<'UNAME'
#!/usr/bin/env bash
case "$1" in
  -s) echo Linux ;;
  -m) echo x86_64 ;;
  *) exit 2 ;;
esac
UNAME
cat >"$tmp/tools/curl" <<'CURL'
#!/usr/bin/env bash
set -euo pipefail
url=''
dest=''
while [ "$#" -gt 0 ]; do
  case "$1" in
    https://*) url="$1"; shift ;;
    -o) dest="$2"; shift 2 ;;
    *) shift ;;
  esac
done
case "$url" in
  */SHA256SUMS)
    case "$TEST_CASE" in
      missing) exit 22 ;;
      duplicate|malformed|wrong-asset) cp "$TEST_DATA/$TEST_CASE" "$dest" ;;
      *) cp "$TEST_DATA/SHA256SUMS" "$dest" ;;
    esac ;;
  */lumen-cli-x86_64-unknown-linux-gnu)
    if [ "$TEST_CASE" = mismatch ]; then
      cp "$TEST_DATA/changed" "$dest"
    else
      cp "$TEST_DATA/lumen-cli-x86_64-unknown-linux-gnu" "$dest"
    fi ;;
  *) exit 2 ;;
esac
CURL
chmod +x "$tmp/tools/uname" "$tmp/tools/curl"

for test_case in valid mismatch missing duplicate malformed wrong-asset; do
  prefix="$tmp/$test_case-prefix"
  mkdir -p "$prefix/bin"
  printf 'previous install\n' >"$prefix/bin/lumen"
  marker="$prefix/version-ran"
  if env LUMEN_INSTALL="$prefix" LUMEN_RELEASE=test HOME="$tmp" \
    TEST_DATA="$tmp" TEST_CASE="$test_case" TEST_EXECUTED="$marker" \
    PATH="$tmp/tools:$prefix/bin:$PATH" bash "$dir/install.sh" >"$prefix/log" 2>&1; then
    if [ "$test_case" != valid ]; then echo "$test_case unexpectedly installed" >&2; exit 1; fi
    cmp "$tmp/$asset" "$prefix/bin/lumen"
    test -x "$prefix/bin/lumen"
    grep -qx yes "$marker"
  else
    if [ "$test_case" = valid ]; then cat "$prefix/log" >&2; exit 1; fi
    grep -qx 'previous install' "$prefix/bin/lumen"
    test ! -e "$marker"
    case "$test_case" in
      mismatch) grep -q 'SHA-256 checksum mismatch' "$prefix/log" ;;
      missing) grep -q 'could not download SHA256SUMS' "$prefix/log" ;;
      *) grep -q 'exactly one valid checksum' "$prefix/log" ;;
    esac
  fi
  printf 'PASS: %s\n' "$test_case"
done
