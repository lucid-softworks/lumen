#!/usr/bin/env bash
set -euo pipefail

# Cargo knows the package names even when they differ from directory names.
packages() {
  cargo metadata --no-deps --format-version 1 --manifest-path "$1" |
    jq -c '[.packages[].name] - ["lumen"] | sort'
}

current=$(packages Cargo.toml)
previous='[]'
tag=$(git tag --merged HEAD --list 'v[0-9]*' --sort=-version:refname |
  awk '/^v[0-9]+\.[0-9]+\.[0-9]+$/ && !found { print; found = 1 }')
if [[ -n "$tag" ]]; then
  tmp=$(mktemp -d)
  trap 'rm -rf "$tmp"' EXIT
  git archive "$tag" | tar -x -C "$tmp"
  previous=$(packages "$tmp/Cargo.toml")
fi

cat release-plz.toml
printf 'changelog_include = %s\n' "$current"

# A shared tag makes release-plz look up each package in the tagged workspace.
# Only for release-pr, give new packages a pattern with no matching tag.
jq -r --argjson previous "$previous" '. - $previous | .[]' <<< "$current" |
  while read -r name; do
    printf '\n[[package]]\nname = "%s"\ngit_tag_name = "%s-v{{ version }}"\n' "$name" "$name"
  done
