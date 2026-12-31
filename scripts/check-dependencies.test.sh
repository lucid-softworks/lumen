#!/usr/bin/env bash
set -euo pipefail

checker="$(cd "$(dirname "$0")" && pwd)/check-dependencies.py"
repo=$(mktemp -d)
trap 'rm -rf "$repo"' EXIT
cd "$repo"
git init -q

# Write trees directly so the test needs no Git identity or network access.
echo '[dependencies]
existing = "1"
removed = "1"' > Cargo.toml
echo '{"dependencies":{"existing":"1"}}' > package.json
git add .
base=$(git write-tree)

echo '[dependencies]
existing = "2"
local = { path = "local" }
lucid-url = { git = "https://github.com/lucid-softworks/url", rev = "abc" }
other = { git = "https://github.com/lucid-softworks/other.git" }' > Cargo.toml
echo '[[package]]
name = "lucid-url"
source = "git+https://github.com/lucid-softworks/url?rev=abc#abc"' > Cargo.lock
echo '{"dependencies":{"existing":"2"}}' > package.json
git add .
python3 -I "$checker" "$base" "$(git write-tree)"

cat >> Cargo.toml <<'TOML'
[workspace.dependencies]
alias = { package = "new-crate", version = "1" }
[target.'cfg(unix)'.dependencies]
aube = { version = "2", optional = true }
[build-dependencies]
builder = { git = "https://example.org/builder" }
[dev-dependencies]
helper = "1"
lucid-fake = "1"
lookalike = { git = "https://github.com/lucid-softworks-fork/url" }
traversal = { git = "https://github.com/lucid-softworks/../other/url" }
TOML
echo '[[package]]
name = "outside"
source = "git+https://github.com/other/url#abc"
[[package]]
name = "transitive"
source = "registry+https://example.org"' >> Cargo.lock
mkdir example
echo '{"devDependencies":{"alias":"npm:@scope/tool@1"}}' > example/package.json
echo '{"packages":{"node_modules/a/node_modules/child":{}}}' > example/package-lock.json
git add .
if output=$(python3 -I "$checker" "$base" "$(git write-tree)" 2>&1); then
    echo "Expected new dependencies to fail the check" >&2
    exit 1
fi
for package in new-crate aube builder helper lucid-fake lookalike traversal outside transitive @scope/tool child; do
    grep -Fq "  - $package" <<< "$output" || { echo "$output" >&2; exit 1; }
done
