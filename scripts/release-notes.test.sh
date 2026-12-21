#!/usr/bin/env bash
set -euo pipefail

script="$(dirname "$0")/release-notes.sh"
changelog='# Changelog
## [Unreleased]
- work in progress
## [1.2.30](compare)
- newer
## [1.2.3](compare) - 2026-12-21

### Added

- first

### Performance

- second ([#42](link))

## [1.2.2]

## [1.2.1]
- oldest'

notes() {
  bash "$script" "$1" <<< "$changelog"
}

[[ $(notes v1.2.3) == '### Added

- first

### Performance

- second ([#42](link))' ]]
[[ $(notes v1.2.1) == '- oldest' ]]
for tag in v1.2.2 v1.2.4 v1.2 main; do
  if notes "$tag" 2>/dev/null; then
    echo "Unexpected success for $tag" >&2
    exit 1
  fi
done
