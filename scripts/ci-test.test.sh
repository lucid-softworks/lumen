#!/usr/bin/env bash
# Check target discovery and cleanup without compiling Rust in the scripts job.
set -euo pipefail
dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
cd "$tmp"
mkdir -p crates/lumen/tests bin
cat >original <<'TOML'
[package]
name = "lumen"
[[test]]
name = "optional"
required-features = ["embed"]
TOML
cp original crates/lumen/Cargo.toml
touch crates/lumen/tests/{optional,first,second,file_diagnostics}.rs
echo 'std::env::current_exe()' >crates/lumen/tests/subprocess.rs
cat >bin/cargo <<'CARGO'
#!/usr/bin/env bash
set -euo pipefail
if [[ "$*" == "test --locked --no-fail-fast -p lumen-sandbox" ]]; then exit 0; fi
test "$*" = 'test --locked -p lumen'
cd crates/lumen
grep -qx 'autotests = false' Cargo.toml
grep -qx 'name = "subprocess"' Cargo.toml
grep -qx 'name = "file_diagnostics"' Cargo.toml
grep -qx 'name = "ci_integration"' Cargo.toml
grep -Fxq 'required-features = ["embed"]' Cargo.toml
grep -Fxq '#[path = "first.rs"] mod test_first;' tests/ci_integration.rs
grep -Fxq '#[path = "second.rs"] mod test_second;' tests/ci_integration.rs
test "$(wc -l <tests/ci_integration.rs)" = 2
exit 42
CARGO
chmod +x bin/cargo
status=0
PATH="$tmp/bin:$PATH" python3 "$dir/ci-test.py" jit || status=$?
test "$status" = 42
cmp original crates/lumen/Cargo.toml
test ! -e crates/lumen/tests/ci_integration.rs
