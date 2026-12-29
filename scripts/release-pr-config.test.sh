#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/.."
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
script="$PWD/scripts/release-pr-config.sh"
cp release-plz.toml "$tmp/"
cd "$tmp"
git init -q

crate() {
  mkdir -p "crates/$1/src"
  touch "crates/$1/src/lib.rs"
  printf '[package]\nname = "%s"\nversion = "0.1.0"\n' "$2" > "crates/$1/Cargo.toml"
}

release() {
  git add Cargo.toml crates
  git -c user.name=test -c user.email=test@example.com commit -qm "$1"
  git tag "$1"
}

printf '[workspace]\nmembers = ["crates/*"]\nresolver = "2"\n' > Cargo.toml
crate lumen lumen
crate existing existing
release v2.0.9

# Two new packages, including a name that differs from its directory.
crate network lumen-network
crate storage storage

check_config() {
  bash "$script" > config
  python3 - "$@" <<'PY'
import sys
import tomllib
from pathlib import Path

members = {"lumen", "existing", "lumen-network", "storage"}
config = tomllib.loads(Path("config").read_text())
defaults = config["workspace"]
packages = {p["name"]: p for p in config["package"]}
included = set(packages["lumen"]["changelog_include"])
assert included == members - {"lumen"}, included ^ (members - {"lumen"})
for name in members:
    settings = defaults | packages.get(name, {})
    assert settings["git_only"] and settings.get("release", True), name
    assert settings["git_tag_enable"] == (name == "lumen"), name
    assert settings["changelog_update"] == (name == "lumen"), name
assert set(packages) == {"lumen", *sys.argv[1:]}, packages
for name in sys.argv[1:]:
    assert packages[name]["git_tag_name"] == name + "-v{{ version }}", name
PY
}

check_config lumen-network storage

# Once tagged, both use the shared tag and still contribute to the changelog.
release v2.0.10
git tag v3.0.0-rc.1 v2.0.9
check_config
