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

## Peers and optional dependencies

Lumen links compatible peer providers from the project or dependency graph.
During fresh resolution it prefers a compatible direct pin, then the highest
compatible provider already resolved. It fetches a missing required peer
from the registry. Optional peers are linked only when a suitable provider
is present. A frozen install follows the selected lockfile's pins.

Optional dependencies take precedence over regular requests with the same
name. Lumen filters optional packages by npm OS and CPU constraints.
A failed optional download can be omitted if no required path needs it.
The native lock captures the selected packages for the current platform.
When moving to a different target, resolve from the manifest again to
include that target's optional packages.

A version has one shared set of links per graph. Conflicting peer contexts
for the same version cannot be represented. Use the originating manager
for those lockfiles. Lumen does not run native build scripts.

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
absolute directory to relocate it. The store filesystem must support hard
links. Projects use symlinks and can live on another filesystem.

New files use the first base64 character of their digest to select one of
64 directories. Lumen can still read files stored under two-character
prefixes, including offline installs without cached tarballs.

The store holds verified archives, content-addressed files and complete
dependency trees under `graphs/`. Each graph contains hard links to the files
and relative symlinks from each package to its own dependencies. Different
versions can coexist. A project's `node_modules/.lumen/graph` symlink points
to its shared graph by absolute path. Direct dependencies link through it.
Run `lumen install` again after relocating the store.

A binary install plan records the root pins and file and link metadata for
the resolved tree. Its key covers the selected lockfile's name and contents,
the manifest dependency requests and both registry endpoints. Projects with
matching inputs reuse the same package directories. Reinstalling after
deleting `node_modules` only recreates the project's links when the plan
and shared files validate. The plan is disposable and stays in the store.
On glibc Linux x86-64, Lumen maps plans of at least 64 KiB read-only and
checks file metadata relative to the graph directory. Lumen replaces
published graphs by rename. Do not truncate or edit a plan in place
during an install.

Treat the store as trusted, private to your user and read-only to projects.
The fast path checks file metadata without rehashing contents. Changing a
shared file or adding files in a shared directory can affect other projects.
A damaged plan or a changed or missing tracked file triggers a rebuild.
Lumen verifies cached file hashes against checksummed archive indexes,
then falls back to verified archives or a new download. Offline recovery
requires sufficient cached data. Removing a dependency leaves shared graphs
and files available to other projects. There is no automatic garbage collection.

## Download and installation concurrency

As each registry response arrives, Lumen resolves the package and starts
its download and child lookups. Parents requesting different versions of
the same package share one metadata fetch. Lumen indexes complete release records
by byte range as decoded chunks arrive. It validates the entire response
before selecting a version and parses individual records on demand. It caches parsed semantic versions per package. On x86-64,
SSE2 scans JSON strings for escapes, quotes and control characters.
When starting without a resolved graph, Lumen can fetch metadata for a
missing required peer while ordinary dependencies resolve. It still waits
for the complete set of providers before choosing a peer version. Optional
peers alone do not trigger lookups. A priority queue favors root lookups,
required peers and deeper dependency chains. Another request for the same
queued package raises its priority without issuing another GET.

During a fresh resolution against the public npm registry, a complete
release inside an unfinished document can trigger child metadata requests.
Lumen considers exact versions, tags and compatible latest releases. It
limits previews to eight direct children per document and 32 per install.
These previews exclude optional dependencies, never cross registries and
cannot recursively trigger more previews. Version selection and archive
downloads still require the complete validated document.

During an install, Lumen caches DNS results and reuses connections by origin. Each registry resolves
independently. New connections rotate through the first group of addresses
of the same IP family, keeping the remaining addresses as fallbacks. For HTTPS, Lumen negotiates HTTP/2 over
verified TLS and shares up to eight connections per origin. The first two
handshakes can run concurrently. Requests use the first ready connection,
and demand from active streams determines when to open more. A socket owner
handles frames and flow control for each connection. Requests favor
connections with low header latency, fewer active streams and less queued
data relative to measured throughput. HTTP/1.1 is available
when negotiation fails or a stream closes before headers arrive. Lumen
never retries a partially delivered body. Set `LUMEN_HTTP2=0` to use
HTTP/1.1 alone. Idle HTTP/1.1 connections are ranked by time to status line.

On Unix, set `LUMEN_TLS_SESSION_DIR` to an absolute path to a private
directory owned by the current user (mode 0700) to enable cross-install
TLS resumption. Treat this directory as sensitive and keep it outside
project and store directories. Lumen caches single-use sessions for at
most ten minutes for registry.npmjs.org and npm.jsr.io on port 443.
Custom SSL_CERT_FILE or SSL_CERT_DIR settings disable this cache.
By default, no sessions are persisted.

With automatic concurrency, every 24 successful HTTP/2 responses allow
one backup GET on a different public npm or JSR connection with fewer
than three active requests. Only one backup may wait for headers per
origin at a time. Metadata waits twice the smoothed header latency
(35–350 ms), archives three times (45–600 ms). A backup can start only
before headers arrive. Every second credit is reserved for the final few
in-flight downloads after the queue closes. Those requests use the recent
90th percentile of header latency, bounded to 20–120 ms. Each type of
credit is capped at one. Lumen cancels the losing stream. Custom endpoints never receive backup requests.

Lumen loads the TLS trust configuration while resolving the first HTTPS
host and decompresses gzip metadata as it arrives.
When multiple HTTPS roots need resolution, spare network slots can open up
to 28 extra HTTP/1.1 connections or warm the HTTP/2 pool ahead of child lookups. This can
increase TLS traffic for small dependency trees. Metadata requests take
priority over queued archives. When a frozen lockfile contains more packages
than network slots, Lumen queues reachable optional packages first so large
platform binaries can download alongside the rest of the graph. It queues
the roots next. Within each group it favors shared dependencies and
packages with more children and grandchildren. Direct child order breaks ties.
Among queued requests, Lumen prioritizes archives with a higher estimated
cost. It uses registry unpacked size and file count when available, or
the sizes of existing store indexes and compressed archives. Without
hints, the queue preserves the resolver’s order.

When an online install starts with an empty store, dispatchers can start
downloads without probing for each missing archive and index. Extractors
create package directories as the responses arrive. On Unix they write the
first batch of verified indexes in a private directory. Once all workers
finish, Lumen publishes the directory by rename. If another installer has
already populated the index, Lumen merges the verified records by key.
An existing store containing only tarballs still uses the normal cache lookup.

Up to eight dispatch threads handle multiple outstanding HTTP/2 requests
each. Ready headers wake the dispatcher. The network permit stays with
the response until its body is released. Download workers pass archives to a separate extraction pool that grows
as the number of scheduled packages increases. On x86-64 with PCLMULQDQ,
gzip uses hardware-assisted CRC-32 for chunks of at least 128 bytes. HTTP/2
streams pass directly to extractors. For HTTP/1.1, archives
smaller than 128 KiB transfer in one piece. Larger archives stream through
a bounded queue of up to four 128 KiB chunks each. Download workers
reuse drained buffers. The inflater can pass its allocation to the
writer while retaining only the 32 KiB history needed by DEFLATE.
On CPUs with BMI2 and AVX2, the streaming decoder also uses the buffered
decoder’s fast loop for eligible dynamic blocks. It switches back to scalar
decoding at input or output boundaries. The extractor requires
successful HTTP completion and checks the compressed SHA-512 digest before
publishing files. After 512 KiB of inflated data, a writer can hash and
stage files while decompression continues, with up to three chunks queued.
Large archives can borrow a free filesystem slot to create and hash
independent files in parallel, then publish verified hard links in
parallel. A bounded pool of reusable helpers can steal queued batches from
other helpers. Small files wholly available in a chunk can link directly
from the store into staging. Lumen checks the linked file’s type, mode
and bytes before accepting it. Duplicate paths within a batch are
processed in order.
Each extractor builds its part of the cached install plan from the verified
index while other packages are still downloading. Once the graph resolves,
Lumen links completed packages in the staging tree. Packages with optional
dependencies wait until any failed optional branches have been pruned.
After the downloads finish, Lumen closes the registry connections while
publishing the shared graph.

Each package gets its own directory in staging. Lumen creates the parent
directories in order and skips dependency-link jobs for leaf packages.
Projects with at least 24 direct links can build those links concurrently
within the filesystem worker limit. All workers finish before the project
tree is swapped into place. On Unix, verified archive and index updates use
an atomic rename. The linked package files keep their shared inodes.

The default network limit is four times the available CPU count, bounded
between 8 and 64. Frozen installs also limit archive workers to one per six
locked packages, rounded up with a minimum budget of 40, subject to that
network limit. Lumen compares average request time and completions per
second across consecutive batches. It can lower the active limit to half
the starting budget when latency rises without a throughput gain, and
raise it again as performance recovers. When the extraction backlog
reaches one queued package per filesystem worker, Lumen halves the
admission limit for new archive requests until the queue is half full.
Metadata and active transfers can continue. An explicit
`LUMEN_NETWORK_CONCURRENCY` disables automatic network adjustments and backup requests.
Indexed linking and store publication use up to 12 workers,
limited by the available CPUs. Each block of the cached plan shares a path
prefix and covers up to 128 files. Workers check the block digests and
every tracked file in parallel. Large plans distribute blocks in batches
of four. On Linux x86-64 with glibc, a worker can reuse an open directory
for dense blocks with the same package prefix. Set `LUMEN_NETWORK_CONCURRENCY` and
`LUMEN_FS_CONCURRENCY` independently to integers from 1 to 64.

## Current scope

Lumen reads public npm and JSR registry metadata and accepts npm package
aliases. Set `LUMEN_REGISTRY` to an HTTPS registry serving its own tarballs
with SHA-512 integrity metadata. Loopback HTTP on 127.0.0.1 is supported for
testing. Redirects, private registry authentication, Git, local dependencies
and workspaces are unsupported.

Lumen skips lifecycle scripts and executable shims. Packages relying on
those features may be incomplete. Archives must contain regular files
under a single directory. Lumen accepts nested test fixtures, global PAX
comments and repeated files with identical contents and executable flags.
Links, traversal, conflicting duplicate files and a package's top-level
`node_modules` remain blocked. Downloads are limited to 32 MiB each and
expanded package files to 512 MiB per archive.

## Benchmarking installs

Run the opt-in Unix benchmark from the workspace root with a release CLI
and Bun installed. Bun is only used for comparison. The benchmark serves
generated packages over loopback and uses a separate temporary home, cache
and project for each tool and round.

```sh
cargo build --locked --offline --release --no-default-features -p lumen-cli
LUMEN_BENCH_CLI="$PWD/target/release/lumen-cli" \
BUN_BENCH_CLI="$(bun -p process.execPath)" \
cargo test --locked --offline --no-default-features -p lumen-cli \
  --test package_manager bench_install -- --ignored --nocapture
```

Set `LUMEN_BENCH_BASE` to a second CLI to include a baseline. Each fixture
uses one warmup followed by seven measured rounds with rotating tool order.
The table reports median process wall time in milliseconds, including
startup, resolution, installation and exit. It checks every generated JS
file after each command, outside the timed interval. `Bun` uses its default
backend and `Bun-link` requests `--backend=hardlink`. Both use
`--ignore-scripts`. The harness checks hard-link counts on a sample file
for Lumen and Bun-link.

1. Fresh starts with only the project manifest.
2. Frozen keeps the lockfile but deletes the cache and installed tree.
3. Relink keeps the cache and lockfile, deletes the tree and runs offline.
4. Unchanged repeats that offline frozen install with the tree intact.

The fixtures have one, 100 and 400 packages with three, eight and twelve
files per package respectively. Each group of ten has one root and nine
transitive packages. These are small, unique files on a local registry.
External registry latency, lifecycle builds and disk-cold reads are outside
the scope of this benchmark.

To measure the filesystem work separately, run the following control on Unix.

```sh
cargo test --release --locked --offline --no-default-features -p lumen-cli \
  --test package_manager bench_cold_files -- --ignored --nocapture
```

It times creating and writing 800 and 4,800 small files with and without a
hard link per file. It prepares the directories, paths and bytes before
timing, alternates the order, then checks every link count. The medians
exclude registry access, archive processing, index publication and project
links. This control helps explain filesystem costs on the test machine.
