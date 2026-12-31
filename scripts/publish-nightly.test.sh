#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
python3 - <<'PY'
from pathlib import Path
import hashlib
import runpy
import tempfile

publish = runpy.run_path("publish-nightly.py")["publish"]
with tempfile.TemporaryDirectory() as tmp:
    directory = Path(tmp)
    asset_names = publish.__globals__["asset_names"]
    assert "lumen-cli-x86_64-pc-windows-msvc.exe" in asset_names()
    assert "lumen-cli-x86_64-pc-windows-msvc.zip" in asset_names()
    assert "SHA256SUMS" in asset_names()
    for name in asset_names():
        (directory / name).write_bytes(b"binary")
    original = {str(i): f.name for i, f in enumerate(directory.iterdir())}

    def run(*args):
        global tag
        calls.append(args)
        if args[:2] == ("git", "ls-remote"):
            return tag
        if args[:2] == ("git", "push"):
            assert args[2] == f"--force-with-lease=refs/tags/nightly:{tag}"
            tag = args[-1].split(":")[0]
        elif args[:3] == ("gh", "api", "--paginate"):
            if "assets?" not in args[3]:
                return "123" if assets else ""
            digest = hashlib.sha256(b"binary").hexdigest()
            return "\n".join(f"{name}\t{i}\tsha256:{digest}" for i, name in assets.items())
        elif args[:3] == ("gh", "release", "upload"):
            for i, file in enumerate(args[4:], len(original)):
                assets[str(i)] = file.name
        elif args[:3] == ("gh", "api", "--method"):
            key = args[4].split("/")[-1]
            if args[3] == "DELETE":
                del assets[key]
            else:
                name = args[-1].split("=")[1]
                assert name not in assets.values()
                assets[key] = name
        elif args[:3] == ("gh", "release", "edit"):
            if fail:
                raise RuntimeError("edit failed")
        else:
            assert args[:3] == ("gh", "release", "create") and "--verify-tag" in args

    publish.__globals__["run"] = run
    calls, assets, tag = [], {}, ""
    publish(directory, "new", "1-1")
    assert tag == "new" and calls[-1][2] == "create"
    retired = {"intel": "lumen-x86_64-apple-darwin", "intel-cli": "lumen-cli-x86_64-apple-darwin"}
    assert not set(retired.values()).intersection(asset_names())
    for fail in (True, False):
        assets, tag = {**original, **retired}, "old"
        try:
            publish(directory, "new", "2-1")
            assert not fail and tag == "new"
            assert set(assets.values()) == set(original.values())
            assert not original.keys() & assets.keys()
        except RuntimeError:
            assert fail and tag == "old"
            assert all(assets[i] == name for i, name in retired.items())
            assert all(assets[i] == name for i, name in original.items())
    calls.clear()
    (directory / "lumen-x86_64-pc-windows-msvc.exe").unlink()
    try:
        publish(directory, "new", "3-1")
        raise AssertionError("missing asset accepted")
    except FileNotFoundError:
        assert not calls
PY
