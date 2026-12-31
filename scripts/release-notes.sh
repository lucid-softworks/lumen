#!/usr/bin/env bash
# Read the tagged changelog from stdin and print just this version's Markdown.
set -euo pipefail

tag=${1:?expected a version tag}
if [[ ! $tag =~ ^v[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
  echo "Invalid release tag: $tag" >&2
  exit 1
fi

awk -v version="${tag#v}" '
  /^## / {
    if (selected) exit
    selected = index($0, "## [" version "]") == 1
    next
  }
  selected { notes = notes $0 "\n" }
  END {
    gsub(/^[[:space:]]+|[[:space:]]+$/, "", notes)
    if (!length(notes)) {
      print "Missing or empty changelog for v" version > "/dev/stderr"
      exit 1
    }
    print notes
  }
'
