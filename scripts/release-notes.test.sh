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

cd "$(dirname "$0")"

# Keep the shared changelog in sync when workspace members change.
python3 - <<'PY'
import tomllib
from pathlib import Path

workspace = tomllib.loads(Path("../Cargo.toml").read_text())["workspace"]
# The scripts job only checks out the root manifest. Crate directories match package names.
members = {Path(member).name for member in workspace["members"]}
config = tomllib.loads(Path("../release-plz.toml").read_text())
defaults = config["workspace"]
packages = {p["name"]: p for p in config["package"]}
included = set(packages["lumen"]["changelog_include"])
assert included == members - {"lumen"}, included ^ (members - {"lumen"})
for name in members:
    settings = defaults | packages.get(name, {})
    assert settings["git_only"] and settings.get("release", True), name
    assert settings["git_tag_enable"] == (name == "lumen"), name
    assert settings["changelog_update"] == (name == "lumen"), name
PY

# Use a fake GitHub API to test the publication step without credentials.
python3 - <<'PY'
import runpy
from unittest.mock import patch

render = runpy.run_path("release-credits.py")["render"]
repo = "org/project"
link = "([#42](https://github.com/org/project/pull/42))"
other = "([#9](https://github.com/org/project/pull/9))"
lines = [
    f"- render @font-face {other} {link}\n",
    f"- second change {link}\n",
    f"- bot update {other}\n",
    "- keep `@scope/pkg` and dev@example.com\n",
    "- use @media ([#1](https://github.com/other/project/pull/1))\n",
]
with patch("subprocess.check_output", side_effect=[
    '{"merged":true,"user":{"type":"User","login":"alice"}}',
    '{"merged":true,"user":{"type":"Bot","login":"deps[bot]"}}',
]) as api:
    assert list(render(lines, repo)) == [
        f"- render `@font-face` {other} by @alice {link}\n",
        f"- second change by @alice {link}\n",
        lines[2],
        lines[3],
        lines[4].replace("@media", "`@media`"),
    ]
    assert [call.args[0][2] for call in api.call_args_list] == [
        "repos/org/project/pulls/42", "repos/org/project/pulls/9"
    ]
PY
