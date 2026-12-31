"""Publish the rolling prerelease without deleting the previous downloads."""
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile


def run(*args):
    return subprocess.check_output(args, text=True).strip()


def asset_names():
    targets = ("aarch64-apple-darwin",
               "aarch64-unknown-linux-gnu", "x86_64-unknown-linux-gnu")
    names = [f"{binary}-{target}" for binary in ("lumen", "lumen-cli") for target in targets]
    names.extend((
        "SHA256SUMS",
        "lumen-x86_64-pc-windows-msvc.exe",
        "lumen-cli-x86_64-pc-windows-msvc.exe",
        "lumen-cli-x86_64-pc-windows-msvc.zip",
    ))
    return names


def published(sha):
    # Listing avoids treating an API error as a missing release on first publication.
    raw = run("gh", "api", "--paginate", "repos/{owner}/{repo}/releases?per_page=100",
              "--jq", '.[] | select(.tag_name == "nightly" and .draft == false)')
    if not raw:
        return False
    release = json.loads(raw)
    assets = release["assets"]
    return (
        release["prerelease"]
        and release["target_commitish"] == sha
        and release["name"] == f"nightly ({sha[:7]})"
        and release["body"] == f"Automated nightly build of {sha}."
        and sorted(a["name"] for a in assets) == sorted(asset_names())
        and all(a["state"] == "uploaded" and a["size"] > 0 and a.get("digest") for a in assets)
        and run("git", "ls-remote", "origin", "refs/tags/nightly").split("\t")[0] == sha
    )


def publish(directory, sha, attempt):
    names = asset_names()
    files = [directory / name for name in names]
    for file in files:
        if not file.stat().st_size:
            raise ValueError(f"Empty asset: {file}")

    tag = "refs/tags/nightly"
    previous = run("git", "ls-remote", "origin", tag).split("\t")[0]
    metadata = ["--prerelease", "--target", sha, "--title", f"nightly ({sha[:7]})",
                "--notes", f"Automated nightly build of {sha}."]
    # A failed API request must not be mistaken for a missing release.
    release = run("gh", "api", "--paginate", "repos/{owner}/{repo}/releases?per_page=100",
                  "--jq", '.[] | select(.tag_name == "nightly" and .draft == false) | .id')

    def move_tag(old, new):
        run("git", "push", f"--force-with-lease={tag}:{old}", "origin", f"{new}:{tag}")

    if not release:
        # Pre-create the ref so release creation doesn't also need to create a tag.
        move_tag(previous, sha)
        run("gh", "release", "create", "nightly", "--verify-tag", *metadata, *files)
        return

    prefix = f"pending-{attempt}-"
    with tempfile.TemporaryDirectory() as tmp:
        staged = [shutil.copyfile(file, Path(tmp) / (prefix + file.name)) for file in files]
        run("gh", "release", "upload", "nightly", *staged)

    assets = {}
    for line in run("gh", "api", "--paginate", f"repos/{{owner}}/{{repo}}/releases/{release}/assets?per_page=100",
                    "--jq", '.[] | [.name, .id, (.digest // "unknown")] | @tsv').splitlines():
        name, asset_id, digest = line.split("\t")
        assets[name] = (asset_id, digest)
    for file in files:
        digest = "sha256:" + hashlib.sha256(file.read_bytes()).hexdigest()
        if assets[prefix + file.name][1] != digest:
            raise ValueError(f"Upload verification failed: {file}")

    def rename(asset_id, name):
        run("gh", "api", "--method", "PATCH", f"repos/{{owner}}/{{repo}}/releases/assets/{asset_id}",
            "-f", f"name={name}")

    undo = []
    try:
        for name in names:
            if name in assets:
                old = assets[name][0]
                rename(old, f"previous-{attempt}-{name}")
                undo.append((rename, old, name))
            new = assets[prefix + name][0]
            rename(new, name)
            undo.append((rename, new, prefix + name))
        move_tag(previous, sha)
        undo.append((move_tag, sha, previous))
        run("gh", "release", "edit", "nightly", *metadata)
    except Exception:
        for operation, *args in reversed(undo):
            operation(*args)
        raise

    # Retire obsolete rolling downloads only after the replacement release succeeds.
    retired = {"lumen-x86_64-apple-darwin", "lumen-cli-x86_64-apple-darwin"}
    for name, (asset_id, _) in assets.items():
        if name in names or name in retired or (name.startswith(("pending-", "previous-")) and not name.startswith(prefix)):
            run("gh", "api", "--method", "DELETE", f"repos/{{owner}}/{{repo}}/releases/assets/{asset_id}")


if __name__ == "__main__":
    sha = os.environ["GITHUB_SHA"]
    if sys.argv[1:] == ["--check"]:
        build = os.environ["GITHUB_EVENT_NAME"] != "schedule" or not published(sha)
        print(f"build={str(build).lower()}")
    elif len(sys.argv) == 1:
        publish(Path("dist"), sha, f"{os.environ['GITHUB_RUN_ID']}-{os.environ['GITHUB_RUN_ATTEMPT']}")
    else:
        sys.exit("Expected --check or no arguments")
