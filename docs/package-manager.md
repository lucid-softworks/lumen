# Managing npm and JSR packages with Lumen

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
| `lumen install --offline` | Require locked resolutions and cached packages. Can be combined with frozen mode. |
| `lumen remove is-odd @types/is-odd` or `lumen rm …` | Remove direct dependencies and prune unreachable packages from the project. |

Explicit versions, npm ranges and registry tags are saved as requested.
Quote ranges containing shell metacharacters, e.g. `lumen add 'is-odd@^3.0.0'`.
Commit `package.json` and the selected lockfile. Ignore `node_modules/`.
If another tool created a nonempty `node_modules`, move it aside first.
When the graph, dependency links and installed file metadata match the last
install, Lumen keeps the existing tree. Otherwise it stages a replacement.

## JSR packages

Use `lumen add jsr:@std/assert` or specify a range with
`lumen add jsr:@std/assert@1`. Import the installed package by its scoped name.

```js
import { assertEquals } from "@std/assert";
assertEquals(2 + 2, 4);
```

Lumen downloads the [npm-compatible build](https://jsr.io/docs/npm-compatibility)
from `https://npm.jsr.io/`. This works alongside regular npm dependencies.
The `jsr:` prefix selects a registry at install time. Runtime imports use
the installed name. Remove the package with `lumen remove @std/assert`.

Lumen saves a `jsr:` range for pnpm and Lumen projects. With npm and Bun
locks it saves an alias such as `npm:@jsr/std__assert@^1.0.0`. When switching
tools, configure `@jsr:registry=https://npm.jsr.io/` in `.npmrc` for clients
that need to resolve the alias. Set `LUMEN_JSR_REGISTRY` to use a compatible
mirror in Lumen.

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

Lumen uses up to 12 workers and reuses HTTP connections within each registry.
A checksummed index maps each verified archive to its extracted files.
Reinstalls verify stored files against the index and hard-link them directly.
Missing or damaged entries trigger recovery from the archive or a new download.
Offline mode requires enough cached data to complete that recovery.

Treat installed files as read-only. Changing permissions and writing in place
can affect every project sharing the inode. The unchanged install check reads
file metadata and link targets and skips hashing file contents.
Reinstall affected projects to refresh their links. Removing a dependency leaves
shared files and archives available to other projects.

## Current scope

Lumen reads public npm and JSR registry metadata and follows regular dependencies.
Set `LUMEN_REGISTRY` to an HTTPS registry serving its own tarballs with
SHA-512 integrity metadata. Loopback HTTP on 127.0.0.1 is supported for testing.
Redirects, private registry authentication, Git, local dependencies, non-JSR aliases,
and workspaces are unsupported.

Lumen skips lifecycle scripts, peer and optional dependency resolution, and
executable shims. Packages relying on those features may be incomplete.
Archives must contain regular files under a single directory and cannot include
links or bundled `node_modules`. Downloads are limited to 32 MiB each and
expanded package files to 512 MiB per archive.
