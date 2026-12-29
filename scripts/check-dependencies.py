"""Compare dependency identities in two Git trees without resolving or installing packages."""

import json
import re
import subprocess
import sys
import tomllib
from pathlib import PurePosixPath


def is_first_party_repo(url):
    # Match a single GitHub repository, never a package name or registry alias.
    return re.fullmatch(
        r"https://github\.com/lucid-softworks/(?!\.{1,2}/?$)[a-zA-Z0-9_.-]+/?", url
    )


def cargo_dependencies(manifest):
    groups = [
        manifest,
        manifest.get("workspace", {}),
        *manifest.get("target", {}).values(),
    ]
    groups.extend(
        {"dependencies": patches} for patches in manifest.get("patch", {}).values()
    )
    for group in groups:
        for key in (
            "dependencies",
            "dev-dependencies",
            "build-dependencies",
            "dev_dependencies",
            "build_dependencies",
            "replace",
        ):
            for name, spec in group.get(key, {}).items():
                if isinstance(spec, dict):
                    if "path" in spec or spec.get("workspace"):
                        # Inherited dependencies are checked at their workspace declaration.
                        continue
                    if is_first_party_repo(spec.get("git", "")):
                        continue
                    name = spec.get("package", name)
                    source = spec.get("git") or spec.get("registry")
                    if source:
                        name += f" ({source})"
                yield name


def dependencies(filename, data):
    if filename == "Cargo.toml":
        yield from cargo_dependencies(tomllib.loads(data))
    elif filename == "Cargo.lock":
        for package in tomllib.loads(data).get("package", []):
            if "source" in package:
                source = package["source"].split("#")[0].split("?")[0]
                if source.startswith("git+") and is_first_party_repo(source[4:]):
                    continue
                yield f"{package['name']} ({source})"
    elif filename == "package.json":
        manifest = json.loads(data)
        for key in (
            "dependencies",
            "devDependencies",
            "optionalDependencies",
            "peerDependencies",
        ):
            for name, spec in manifest.get(key, {}).items():
                if spec.startswith("npm:"):
                    # Keep a leading @ in scoped names, stripping only the version.
                    target = spec.removeprefix("npm:")
                    name = target[:1] + target[1:].split("@", 1)[0]
                yield name
    elif filename == "package-lock.json":
        for path, package in json.loads(data)["packages"].items():
            if "node_modules/" in path and not package.get("link"):
                yield package.get("name", path.rsplit("node_modules/", 1)[1])


def git(*args):
    return subprocess.check_output(["git", *args]).decode()


def inventory(revision):
    result = {}
    for path in git("ls-tree", "-rz", "--name-only", revision).split("\0"):
        filename = PurePosixPath(path).name
        if filename in {
            "Cargo.toml",
            "Cargo.lock",
            "package.json",
            "package-lock.json",
        }:
            try:
                result[path] = set(
                    dependencies(filename, git("show", f"{revision}:{path}"))
                )
            except (ValueError, KeyError) as error:
                sys.exit(f"Cannot read {revision}:{path}: {error}")
    return result


def main(base, head):
    previous = inventory(base)
    failed = False
    for path, packages in inventory(head).items():
        added = sorted(packages - previous.get(path, set()))
        if added:
            failed = True
            print(f"New external dependencies in {path} ({len(added)}):")
            for package in added:
                print(f"  - {package}")
    if failed:
        sys.exit(
            "Please remove the new external dependencies and update the affected lockfiles."
        )


if __name__ == "__main__":
    main(*sys.argv[1:])
