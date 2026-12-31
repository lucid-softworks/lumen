"""Batch auto-discovered integration tests in a disposable CI checkout."""

import platform
import subprocess
import sys
from contextlib import ExitStack
from pathlib import Path


def batch(crate, cleanup):
    # Older runner images can still run the ordinary Cargo suite.
    if sys.version_info < (3, 11):
        print("Python < 3.11, using Cargo's default test discovery", flush=True)
        return
    import tomllib

    root = Path("crates") / crate
    manifest = root / "Cargo.toml"
    original = manifest.read_bytes()
    config = tomllib.loads(original.decode())
    tests = root / "tests"
    targets = config.get("test", [])
    # Do not reinterpret custom layouts or lose directory-based test targets.
    if (
        not config["package"].get("autotests", True)
        or any(tests.glob("*/main.rs"))
        or any("path" in target for target in targets)
        or original.count(b"[package]") != 1
    ):
        return

    explicit = {target["name"] for target in targets}
    extra = []
    modules = []
    for source in sorted(tests.glob("*.rs")):
        if source.stem in explicit:
            continue  # Keep Cargo's required-features and other target settings.
        if not source.stem.isidentifier():
            return
        # worker_threads relaunches itself by exact name. file_diagnostics
        # uses the test name as a filename, where "::" is invalid on Windows.
        if (crate == "lumen" and source.stem == "file_diagnostics") or (
            "current_exe" in source.read_text(encoding="utf-8")
        ):
            extra.append(f'\n[[test]]\nname = "{source.stem}"\n')
        else:
            modules.append(f'#[path = "{source.name}"] mod test_{source.stem};\n')

    harness = tests / "ci_integration.rs"
    with harness.open("x", encoding="utf-8") as output:
        cleanup.callback(harness.unlink)
        output.writelines(modules)
    extra.append('\n[[test]]\nname = "ci_integration"\n')
    cleanup.callback(manifest.write_bytes, original)
    updated = original.replace(b"[package]", b"[package]\nautotests = false")
    manifest.write_bytes(updated + "".join(extra).encode())
    print(f"{crate}: batched {len(modules)} integration targets", flush=True)


if __name__ == "__main__":
    with ExitStack() as cleanup:
        if sys.argv[1:] == ["jit"]:
            # Linux x86-64 already runs the sandbox in the workspace job. Keep its
            # embed feature out of the standalone engine's JIT test build.
            if sys.platform in ("darwin", "win32") or platform.machine() == "aarch64":
                status = subprocess.call(["cargo", "test", "--locked", "--no-fail-fast", "-p", "lumen-sandbox"])
                if status:
                    sys.exit(status)
            batch("lumen", cleanup)
            args = ["-p", "lumen"]
        elif sys.argv[1:] == ["workspace"]:
            for crate in ("lumen-runtime", "lumen-cli"):
                batch(crate, cleanup)
            args = ["--workspace", "--exclude", "lumen", "--no-fail-fast"]
        else:
            sys.exit("Expected jit or workspace")
        sys.exit(subprocess.call(["cargo", "test", "--locked", *args]))
