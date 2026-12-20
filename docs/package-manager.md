# Managing npm packages with Lumen

Run commands in the directory containing your project's `package.json`.
When building from source, use `cargo build -p lumen-cli` and run
`target/debug/lumen-cli` in place of `lumen`.

| Command | Behavior |
| --- | --- |
| `lumen add is-odd` | Resolve the latest tag, save a caret range and install. Creates a manifest if needed. |
| `lumen add -D @types/is-odd@3` | Save the requested range in `devDependencies`. |
| `lumen install` or `lumen i` | Install dependencies and dev dependencies, reusing locked resolutions. |
| `lumen install --frozen-lockfile` | Require an existing lock with the same root requests and complete graph. Leave the lock unchanged. |
| `lumen install --offline` | Require locked resolutions and cached archives. Can be combined with frozen mode. |
| `lumen remove is-odd @types/is-odd` or `lumen rm …` | Remove direct dependencies and prune unreachable packages from the project. |

Explicit versions, npm ranges and registry tags are saved as requested.
Quote ranges containing shell metacharacters, e.g. `lumen add 'is-odd@^3.0.0'`.
Commit `package.json` and `lumen.lock`. Ignore `node_modules/`.
If another tool created a nonempty `node_modules`, move it aside first.
Each successful install replaces the entire Lumen-managed tree.

## Shared storage

The default store is `~/.lumen/store/v1`. Set `LUMEN_STORE_DIR` to an
absolute directory on the same filesystem as your project if necessary.
Hard links must be supported. There is no copy fallback.

Lumen verifies the SHA-512 integrity of each compressed archive before use.
It caches archives for offline installs and stores extracted files by content
hash and executable status. Projects hard-link those files into
`node_modules/.lumen/<package>@<version>/node_modules/<package>`. Relative
symlinks expose direct dependencies at the project root and transitive
dependencies alongside their consumers, so different versions can coexist.

Treat installed files as read-only. Changing permissions and writing in place
can affect every project sharing the inode. Lumen compares stored file contents
against the verified archive on each install and replaces damaged store entries.
Reinstall affected projects to refresh their links. Removing a dependency leaves
shared files and archives available to other projects.

## Current scope

Lumen reads public npm registry metadata and follows regular dependencies.
Set `LUMEN_REGISTRY` to an HTTPS registry serving its own tarballs with
SHA-512 integrity metadata. Loopback HTTP on 127.0.0.1 is supported for testing.
Redirects, private registry authentication, Git, local dependencies, aliases,
workspaces and other package managers' lockfiles are unsupported.

Lumen skips lifecycle scripts, peer and optional dependency resolution, and
executable shims. Packages relying on those features may be incomplete.
Archives must contain regular files under a single directory and cannot include
links or bundled `node_modules`. Downloads are limited to 128 MiB each and
expanded package files to 512 MiB per archive.
