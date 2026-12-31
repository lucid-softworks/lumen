#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
python3 -I - <<'PY'
import contextlib
import io
import json
import os
import runpy
import subprocess
import sys
from unittest.mock import patch

nightly = runpy.run_path("publish-nightly.py")
published = nightly["published"]
sha = "a" * 40
assets = [dict(name=name, size=1, state="uploaded", digest="sha256:" + "0" * 64)
          for name in nightly["asset_names"]()]
assert len(assets) == 10
release = dict(target_commitish=sha, prerelease=True, assets=assets,
               name="nightly (aaaaaaa)", body=f"Automated nightly build of {sha}.")


def check(metadata, tag=sha):
    def run(command, *args):
        if command == "gh":
            return json.dumps(metadata) if metadata else ""
        assert command == "git" and args == ("ls-remote", "origin", "refs/tags/nightly")
        return tag + "\trefs/tags/nightly"
    with patch.dict(published.__globals__, run=run):
        return published(sha)


assert check(release)
assert not check(release | dict(assets=[a for a in assets if a["name"] != "SHA256SUMS"]))
assert not check(None)
assert not check(release, "old")
assert not check(release, "")
for change in (dict(target_commitish="old"), dict(prerelease=False), dict(name="old"),
               dict(body="old"), dict(assets=assets[:-1]),
               dict(assets=assets + [dict(name="previous-1-lumen")])):
    assert not check(release | change)
for change in (dict(size=0), dict(state="starter"), dict(digest=None)):
    assert not check(release | dict(assets=[assets[0] | change, *assets[1:]]))

with patch.dict(os.environ, GITHUB_SHA=sha, GITHUB_EVENT_NAME="workflow_dispatch"), \
     patch.object(sys, "argv", ["publish-nightly.py", "--check"]), \
     patch.object(subprocess, "check_output", side_effect=AssertionError), \
     contextlib.redirect_stdout(io.StringIO()) as output:
    runpy.run_path("publish-nightly.py", run_name="__main__")
    assert output.getvalue() == "build=true\n"

plan = runpy.run_path("pages-build.py")["plan"]
assert plan(sha, "workflow_dispatch") == (True, "")
paths = ["site", "scripts", "crates", ".cargo", "Cargo.toml", "Cargo.lock",
         ".github", "rust-toolchain.toml", "docs", "new-input"]
tree = {path: "old" for path in paths}


def pages(state="success", current=tree, truncated=False):
    def api(path):
        if path == "deployments?environment=github-pages&per_page=1":
            return [{"id": 1, "sha": "before"}] if state else []
        if path == "deployments/1/statuses?per_page=1":
            return [] if state == "missing" else [{"state": state}]
        assert path in ("git/trees/before", "git/trees/" + sha)
        entries = tree if path.endswith("before") else current
        return dict(truncated=truncated, tree=[
            dict(path=p, sha=value, mode="040000") for p, value in entries.items()])
    with patch.dict(plan.__globals__, api=api):
        return plan(sha, "schedule")


assert pages() == (False, "")
assert pages(current=tree | {"docs": "new"}) == (False, "")
build, bundle = pages(None)
assert build and bundle
for state in ("failure", "error", "inactive", "pending", "in_progress", "missing"):
    assert pages(state) == (True, bundle)
assert pages(current=tree | {"site": "new"}) == (True, bundle)
for path in set(paths) - {"site", "docs"}:
    for changed in (tree | {path: "new"}, {k: v for k, v in tree.items() if k != path}):
        build, key = pages(current=changed)
        assert build and key and key != bundle
try:
    pages(truncated=True)
    raise AssertionError("Incomplete tree accepted")
except RuntimeError:
    pass

with patch.object(subprocess, "check_output", side_effect=subprocess.CalledProcessError(1, "gh")):
    for function, args in ((published, (sha,)), (plan, (sha, "schedule"))):
        try:
            function(*args)
            raise AssertionError("API error swallowed")
        except subprocess.CalledProcessError:
            pass
PY
