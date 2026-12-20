# Managing npm packages with Lumen

Package management runs entirely in Rust without starting a JavaScript runtime.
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
Commit `package.json` and the selected lockfile. Ignore `node_modules/`.
If another tool created a nonempty `node_modules`, move it aside first.
Each successful install replaces the entire Lumen-managed tree.

## Lockfile selection

Lumen uses an existing lockfile from the current directory. If more than one
exists, it prefers the manager named in the manifest's `packageManager` field.
Otherwise it checks these files in order.

1. `pnpm-lock.yaml` (lockfile version 9)
2. `bun.lock` (text versions 0–2)
3. `npm-shrinkwrap.json` or `package-lock.json` (versions 2 and 3)
4. `lumen.lock`, created only when no other lockfile is present

An unchanged install leaves the selected third-party lockfile byte-for-byte
intact. Lumen uses the recorded versions and integrity hashes even when a newer
version matches the range. Adding or removing dependencies, or installing after
a dependency change in `package.json`, updates that same file. Other lockfiles
stay untouched. Edits can reformat the file and remove comments. The pnpm
reader supports block mappings, sequences and inline collections. YAML anchors,
aliases and multiline scalars are unsupported.

Use `--frozen-lockfile` in CI to reject manifest changes. An invalid or
unsupported selected lockfile causes an error. Convert legacy binary
`bun.lockb` to text with Bun first. Use the original manager for workspaces,
peer-specific snapshots, or extra dependency branches that Lumen cannot safely
rewrite.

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
and workspaces are unsupported.

Lumen skips lifecycle scripts, peer and optional dependency resolution, and
executable shims. Packages relying on those features may be incomplete.
Archives must contain regular files under a single directory and cannot include
links or bundled `node_modules`. Downloads are limited to 32 MiB each and
expanded package files to 512 MiB per archive.
