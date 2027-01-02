# Lumen development guide

Lumen is a JavaScript **engine** written from scratch in Rust and a **runtime**
that adds an event loop and host APIs. Both the standalone engine and the CLI
default to the JIT where supported. On Linux x86-64, the CLI also uses
`mimalloc` and stackful fibers backed by `corosensei` by default.
The standalone engine builds with only the Rust standard library.

## The engine (`crates/lumen`)

A lexer, parser, and **three execution tiers**:

- a **tree-walking interpreter** — the reference oracle: the spec semantics live here, and
  every other tier must match it observably (a differential fuzzer, `lumen-difftest`, holds
  them to that);
- a **bytecode VM** — functions compile whole (or not at all — no deoptimization) to
  a stack machine with slot-homed locals, per-site inline caches for property and free-name
  access backed by object shapes (hidden classes), and dense-array element fast paths;
- a **native template JIT** for ARM64 and x86-64 on macOS, Linux, and Windows.
  Both backends use guarded inline caches and native arithmetic, with checked
  runtime helpers for other cases. On x86-64, eligible calls enter compiled
  code directly using pooled frames. Numeric loops can keep locals and stable
  object fields in registers. Other architectures use the bytecode VM.

Select a tier with `--tier=interp|bytecode|jit` before the script name or set
`LUMEN_TIER`. A command-line choice takes precedence. Functions tier up
after a call-count threshold, or immediately for bodies with loops.
To use the bytecode VM for one run, try `lumen-cli --tier=bytecode file.js`.

On Linux, `LUMEN_CPU_AFFINITY=current` pins the CLI to the logical CPU where
it starts. Worker threads and child processes inherit the mask. This can
reduce migration overhead for short serial jobs that use native addons.
Leave it unset for parallel work and normal system scheduling.

The language surface: generators and `async`/`await` running on stackful coroutines (async
bodies suspend on the bytecode VM itself), full `RegExp` (including `\p{…}` and inline
modifiers), typed arrays, `Proxy`/`Reflect`, ES modules (top-level await, `import defer`,
source phase), `Intl`, and `Temporal`.

`Intl` (ECMA-402) and `Temporal` are behind the default-on `intl` and `temporal` Cargo features.
The CLDR data tables included by `intl` are the largest single contributor to binary size (~3 MB
of the release binary). Build with `--no-default-features` for a small engine: the `Intl` and
`Temporal` globals are absent, `Date.prototype.toTemporalInstant` is omitted, and the `toLocale*`
methods degrade to their locale-independent forms, the way engines built without i18n do. Either
feature can be enabled independently.

The JIT maps executable memory
through raw platform declarations (`mmap`/`mprotect`, macOS `MAP_JIT`, or Windows
`VirtualAlloc`/`VirtualProtect`) rather than libc. Pages are writable only while code is copied,
then executable/read-only, and instruction caches are synchronized where required. The
interpreter and bytecode VM are safe Rust; `unsafe` is concentrated where machine
code meets the object graph (the JIT's executable pages and its templates' raw reads — every
baked offset is *measured at runtime* against the live types and fails closed to the checked
helper if anything doesn't hold) and in the N-API addon loader's `dlopen` bridge.

**Passes 100% of [tc39/test262](https://github.com/tc39/test262): 53,400/53,400** (including
annexB, intl402, and staging) — on the default JIT tier and under `LUMEN_TIER=interp`.

Extracted from — and used by — the [lucid-softworks/browser](https://github.com/lucid-softworks/browser)
engine as its JS backend (`backend-lumen`), with full git history.

## The runtime

See [async context support](async-context.md) for context propagation, promise hooks, and Node.js
async resource APIs.

A curated `embed` API on the engine exposes just enough — native-function registration, a
typed host-state slot, and event-loop hooks — for a runtime layer to be assembled from
independent op crates, without leaking the interpreter's internals into the published API.
On top of that:

- **Event loop** (`lumen-runtime`) — the main realm and each worker run the same scheduler
  on the thread that owns their engine. Blocking work runs on a std thread pool and returns
  over `mpsc`. Each turn runs queued callbacks, one batch of immediates, due timers and up
  to 64 completions. A continuously busy channel therefore yields to timers and callbacks.
  The loop also checks due timers before the first immediate batch and runs a microtask
  checkpoint after each callback. When no work is ready, it waits on the channel until
  the next deadline, with shorter waits for signal listeners and worker termination.
- **Timers** (`lumen-timers`) — the loop compares the front of a zero-delay FIFO with the
  earliest heap deadline, breaking ties by timer ID. A stalled interval fires once
  instead of replaying every missed tick. Immediates scheduled during a batch run on the next
  turn. Both queues claim callbacks just before dispatch so an earlier callback can still
  cancel a later one. Unreferenced handles can fire while other work keeps the loop alive.
  Immediate handles query both native queues for `hasRef()`. Clearing or claiming the callback
  removes its reference. Node invokes the callback with the original handle as `this`, so
  `this.hasRef()` is already false inside a regular function.
  Run the standard-library driver in `scripts/bench-event-loop.rs` to
  compare release builds. Set `LUMEN_TIER=interp` for a separate interpreter-only run.
- **`console` and `process`** — streaming `console.*`; `process.argv`/`env`/`platform`/
  `cwd()`/`exit()`/`nextTick()`.
- **Filesystem** (`lumen-fs`) — synchronous ops (`readFileSync`, `writeFileSync`,
  `existsSync`, `mkdirSync`, `readdirSync`, …), file handles via a resource table
  (`openSync`/`readSync`/`writeSync`/`closeSync`), and async `fs.promises.readFile`/
  `writeFile` on the thread pool. Plain `fs.readFile(path, callback)` binary reads also run
  on the pool. The owning realm constructs the Buffer and invokes the callback.
- **Web platform** (`lumen-web`) — a growing slice of the WinterTC Minimum Common API:
  `Event`/`EventTarget`/`CustomEvent`/`AbortController`/`AbortSignal`/`DOMException`,
  `TextEncoder`/`TextDecoder`, `atob`/`btoa`, `structuredClone`, `URL`/`URLSearchParams`,
  `performance.now()`, `crypto.getRandomValues`/`randomUUID`/`subtle.digest` (SHA-256), and
  `fetch`/`Headers`/`Request`/`Response`. See the checklist at the top of
  `crates/lumen-web/src/lib.rs` for what's implemented vs. deferred (streams, `Blob`/
  `FormData`, `URLPattern`, …).

  `fetch` speaks HTTP/1.1 over `std::net`. HTTPS uses dynamically loaded OpenSSL
  with peer and hostname verification.

  `Lumen.serve((request) => Response)` is the matching HTTP/1.1 **server** — not a WinterTC API,
  but the cross-runtime `serve(handler)` convention (Deno/Bun/Workers), so a Hono app runs with
  `Lumen.serve(app.fetch)`. v1 is single-accept, `Connection: close`, buffered bodies, http only
  (see `crates/lumen-web/src/server.rs`). Cold-start and usage: `examples/hono-app`.

- **Modules — both CommonJS and ESM.** `lumen-cli` picks the module kind the way Node does:
  `.mjs` is ESM, `.cjs` is CommonJS, `.js` follows the nearest `package.json` `"type"`. ES
  modules run through the engine's real module graph (linking, top-level `await`); `import`
  specifiers resolve against disk and `node_modules`, `node:` builtins are importable
  (named imports included), and CommonJS packages interop by default export. CommonJS files
  run as the program entry with `require.main === module`.

- **`node:` compatibility** (`lumen-node`) — a CommonJS `require` with `node_modules`
  resolution and the module wrapper, `package.json` `main`/`exports`, the `node:path`/
  `node:os`/`node:fs` builtins, and `Buffer`, so packages written against the `node:` surface
  run. See the checklist at the top of `crates/lumen-node/src/lib.rs` for the deferred pieces
  (subpath-pattern exports, the full N-API surface).

  **Native addons** load too: `require('./addon.node')` dlopens the compiled library and runs its
  N-API registration, resolving the addon's `napi_*` symbols against the lumen executable — the
  same mechanism the `node` binary uses. The N-API surface is implemented from scratch (values,
  properties, functions, callbacks, errors, references, object wrap, classes, promises, buffers,
  typed arrays, async work); the loader reaches `dlopen`/`dlsym` through raw `extern "C"`
  declarations, so no third-party crate is added. See `examples/native-addon`.

  **`vite build` runs on lumen** (`examples/vite-app`): a full Vite production build, bundling
  through Rollup's native N-API addon, transforming with esbuild's service subprocess, over
  ESM↔CommonJS interop and the `node:` surface — building `dist/` and exiting cleanly.
  The [Vite 8 React example](../examples/vite-react/README.md) builds a client app twice in memory.
  It loads synchronous ES modules from CommonJS and runs Rolldown plugin callbacks on the
  JavaScript thread. The Node-API bridge currently supports unbounded callback queues.

- **REPL + CLI** (`lumen-repl`, `lumen-cli`) — an interactive shell with a persistent realm,
  parser-driven incomplete-input detection (multi-line continuation), top-level `await`, and
  loop-to-quiescence so timers and awaited promises settle before the next prompt. Line
  editing is line-buffered (raw-mode/history would need `termios`); use `rlwrap` for arrows
  and history.

### Node.js reference version

Node.js 26 is the reference for `node:` modules, `process`, `Buffer` and other Node.js behavior.
When releases differ, follow the latest Node.js 26 release. Differences from Node.js 24 and earlier
are not regressions.

- Take the expected values of a test from Node.js 26 and name the exact version in a comment, for
  example `Expected values come from Node.js 26.15.1`.
- Some older tests name Node.js 22 or 24. Check them against Node.js 26 when you change that
  behavior.
- Some tests run the `node` on your `PATH` and compare its output with Lumen's. Use Node.js 26 for
  them, as CI does.
- If Lumen differs from Node.js 26 on purpose, say so next to the code or the test.

### Workspace crates

```
lumen          engine (std-only by default; `embed` feature gates the runtime API)
lumen-host     substrate: OpState, ResourceTable, Extension, the thread-pool/callback primitives
lumen-timers   setTimeout/setInterval/queueMicrotask/setImmediate
lumen-fs       filesystem (sync + async)
lumen-web      WinterTC Minimum Common API (Event, URL, crypto, fetch, …)
lumen-node     node: compatibility (require, node:path/os/fs, Buffer)
lumen-runtime  the event loop; assembles the op crates; console + process
lumen-repl     interactive shell
lumen-cli      node/deno-style entrypoint

test262-runner   conformance harness (parallel workers over ./test262)
lumen-difftest   differential fuzzer across the three execution tiers
lumen-wasm       wasm build of the engine
```

The dependency graph is a strict DAG — `lumen ← lumen-host ← {op crates} ← lumen-runtime ←
lumen-repl ← lumen-cli` — so each op crate can be worked on in isolation.

## Platform dependencies

The synchronous `node:sqlite` subset (`DatabaseSync` and `StatementSync`) shares
the system SQLite library with `bun:sqlite`. On Linux, make sure the dynamic
loader can find `libsqlite3.so.0`. On NixOS, include the SQLite library directory
in `LD_LIBRARY_PATH` when running the CLI or SQLite tests.

SQLite 3.54.0 can recompile a cached statement after each parameter change.
For example, with a unique index on `t(g, pos)`, SQLite recompiled
`SELECT id FROM t WHERE g=? ORDER BY pos` on all 100 executions in a direct
SQLite test. The same test on 3.53.3 recorded zero recompilations. Omitting
`ORDER BY pos` also recorded zero on both versions. This can increase query
latency even when `db.query()` returns the same statement.

When comparing results, check the library loaded by the running process with
`db.query("SELECT sqlite_version() AS version").get().version`. Run each library
in a separate process with the same Lumen binary. The
[reproduction in #231](https://github.com/lucid-softworks/lumen/issues/231)
includes the schema and control queries. To isolate SQLite's own work, read
`SQLITE_STMTSTATUS_REPREPARE` with `sqlite3_stmt_status` after repeatedly
resetting, binding and stepping the same prepared statement.

Windows x64 [releases](https://github.com/lucid-softworks/lumen/releases) include
`lumen-cli-x86_64-pc-windows-msvc.zip`. Extract the whole archive and run
`.\lumen-cli-x86_64-pc-windows-msvc.exe file.js` in PowerShell. Keep the bundled
DLLs and `openssl` directory beside the CLI. The standalone engine
(`lumen-x86_64-pc-windows-msvc.exe`) omits runtime APIs.

Windows TLS uses 64-bit OpenSSL 3.2 or newer in the 3.x series. The loader checks
`OPENSSL_DIR` first, then the executable’s adjacent `openssl` directory, then
`C:\Program Files\OpenSSL-Win64`. For source builds or the unbundled CLI, set
`OPENSSL_DIR` to the absolute installation
directory containing `bin\libssl-3-x64.dll` and `bin\libcrypto-3-x64.dll`. The DLLs
are loaded on demand. Verified clients use OpenSSL's [Windows ROOT store loader](https://docs.openssl.org/3.4/man7/OSSL_STORE-winstore/).
The PowerShell build and test commands are

```powershell
cargo build -p lumen-runtime
cargo test -p lumen-runtime --test embedding
cargo test -p lumen-tls
```

## Embedding JavaScript in Rust

`Runtime::new()` exposes all built-ins. The builder starts with no public Node modules.
Select exact names for ESM imports, CommonJS `require`, and `process.getBuiltinModule`.
Bare and `node:` names are equivalent. Add subpaths like `fs/promises` separately.

```rust
use lumen_runtime::{Runtime, Value};

fn profiles() -> Result<(), String> {
    let mut runtime = Runtime::builder()
        .with_console()
        .with_builtins(["fs", "os", "path"])
        .build()?;
    let mut module = runtime.eval_module(r#"
        import * as fs from "fs";
        import * as os from "node:os";
        import * as path from "path";
        export const packages = path.join(os.homedir(), "AppData", "Local", "Packages");
        export default fs.readdirSync(packages)
            .filter(name => name.startsWith("Microsoft.WindowsTerminal"));
    "#, "profiles.mjs")?;
    let entries = module.get("default")?;
    let dir = module.get("packages")?;
    if let Value::Str(path) = dir {
        println!("Searched {path}");
    }
    let count = runtime.engine().ctx().get_member(&entries, "length")
        .map_err(|_| "missing array length")?;
    println!("Found {} packages", count.as_num_opt().unwrap_or_default());
    Ok(())
}
```

`eval_module` drains the event loop and returns a live namespace. Use a distinct key
for each module. The key also determines how relative imports resolve. Missing exports
yield `Value::Undefined`. A rejected or still-pending top-level await returns an error.

The allowlist controls module resolution in this runtime. Host globals (including
`console`, `process`, and `fetch`), internal dependencies, and separate worker runtimes
remain available. Use it for trusted scripts only.

### Precompiling an embedder's startup scripts

Hosts using the `lumen` crate with the `embed` feature can keep a JavaScript
function returned by a startup script, such as an HTTP dispatcher. In `build.rs`,
call `lumen::compile_snapshot` on the script and `lumen::embedded_index` on the
resulting bytes. Save both outputs under `OUT_DIR` and emit a
`cargo:rerun-if-changed` line for each source file.

```rust
let result = engine.eval_embedded_snapshot_value(
    include_bytes!(concat!(env!("OUT_DIR"), "/serve.snap")),
    include!(concat!(env!("OUT_DIR"), "/serve.index.rs")),
);
```

Use only trusted bytes paired with their own index from the same build.
The outer result reports snapshot errors. The inner result contains the raw
JavaScript value or thrown exception. As with `eval_value`, the host decides
when to drain microtasks. See [the runtime bootstrap](../crates/lumen-runtime/src/bootstrap.rs)
for an example of embedding multiple scripts.

## Usage

For a local release on Linux x86-64 with glibc, install Node and the LLVM
tools matching rustc. The default build recipe trains on the CLI defaults
and optimizes for the build machine's CPU.

```sh
rustup component add llvm-tools-preview
bash scripts/build-profiled-cli.sh
./target/profiled-cli/lumen-cli file.js [args]
```

Use `--portable` for a generic x86-64 CPU, as the Linux x86-64 nightly and
release workflows do. Supply a new output directory after the options to
repeat the build. Set `LLVM_PROFDATA` when using LLVM tools outside rustup.

For a single-pass build on any supported runtime platform, use Cargo.
It enables the same runtime defaults without training or native CPU flags.

```sh
cargo build --release -p lumen-cli
./target/release/lumen-cli                 # REPL (or: lumen-cli repl)
./target/release/lumen-cli file.js [args]  # run a script to loop quiescence
./target/release/lumen-cli -e 'code'       # evaluate a string
```

### Application bundles

```sh
lumen build ./a.ts ./b.jsx > app.js
lumen build ./a.ts ./b.jsx --outfile bundle.js
lumen compile ./cli.ts -o my-cli
./my-cli --help
```

Use either form of `build`. By default the JavaScript goes to stdout.
`-o` and `--outfile` create a new file and refuse to replace one. When the
bundle runs, it starts entries in command-line order, shares a module cache,
and evaluates shared dependencies once. Repeating a failed dynamic ES module
import rejects with the original error. If two `export *` sources provide different
bindings under one name, the namespace omits that name and a named import
throws `SyntaxError`. An explicit export resolves the conflict. Building does not run application code.

Experimental `compile` is shorthand for `build --compile --native`.
Both use the same module preparation, native compiler and target linker.
They require Rust, Cargo and matching Lumen runtime sources at build time.
Use `--target <triple>` with the appropriate target libraries and linker.
The resulting executable runs without Cargo. The default name is the
entry stem in the current directory with the target's executable suffix.
For a host executable that embeds an image without invoking Cargo, use
`build --compile` without `--native` or `--target`.

The native compiler uses the JS bundler to lower TSX and unscoped TypeScript
entries that cannot be prepared as CommonJS. Those inputs share the bundle
limitations below. For ES modules requiring live bindings and cycles, use
explicit `.mjs` entries with the native module loader.

To build the CLI itself with only the
workspace crates and Rust standard library, use
`cargo build --locked --release -p lumen-cli --no-default-features`.
This disables the existing optional Linux allocator and fiber dependencies.

- The bundler recognizes static imports and re-exports, literal dynamic
  imports in normal module expressions, literal CommonJS requires, and JSON.
  Relative imports can omit extensions. Use `.mjs` or `.mts` for explicit
  ES modules and `.cjs` or `.cts` for explicit CommonJS.
- TypeScript uses erasable syntax without type checking. For JSX and TSX,
  supply the classic `React.createElement` factory in the module.
- Output is an application script. Builtins use the host's `require`.
  Named imports capture values at module initialization. For mutable bindings
  use namespace imports. For full ESM cycle semantics use the module loader
  or `build --compile`. Computed loads, imports inside template substitutions,
  mixed ESM and CommonJS within one file, and files read via filesystem APIs
  can require external files. Bundles can contain absolute build paths.
- Neither command minifies or tree-shakes the application.

#### Reproduce the benchmarks

```sh
cargo bench --locked -p lumen --features bench --bench internals
cargo build --locked --release -p lumen-cli
rustc --edition 2021 -O scripts/bench-build.rs -o target/bench-build
target/bench-build target/release/lumen-cli "$(bun -p process.execPath)"
```

The parser benchmark uses the engine's existing best-of-25 harness. For a
baseline, use the same `internals.rs` and enable `snapshot::decode` for
`feature = "bench"` on the base commit. The command benchmark compares native
binaries, including process startup and output writes. It checks warmup
outputs, alternates tool order and reports median time over 11 samples.
Lumen `compile` times include Cargo with a warm runtime cache. Bun
`build --compile` packages its runtime. Bun
is needed only to run the comparison. The fixtures cover a small typed CLI,
a TSX entry importing a typed function, the runtime's JavaScript Punycode implementation,
a graph of 100 imported TypeScript modules and a flat file with 4,096 typed
declarations. They measure build time, excluding application startup.

### Standalone executables and ahead-of-time compilation

```sh
./target/release/lumen-cli build --compile app.mjs --outfile my-app
./my-app --help
```

The default output includes the running CLI and a pre-parsed application. It targets the
same OS and CPU as the builder. Omit `--outfile` to use the entry's stem in the
current directory. Builds refuse to overwrite existing files. Arguments go
straight to the application, with the original entry path in `process.argv[1]`.

The builder follows static ES imports, re-exports and resolvable literal
`import("./module.mjs")` calls. Dynamic modules stay lazy. For CommonJS entries it
bundles resolvable literal `require("…")` calls, including CommonJS TypeScript
and JSON dependencies. It parses the program without running it. Computed imports,
imports with runtime options, computed or unresolved requires, CommonJS bridges from ESM, native addons and
files opened through filesystem APIs can still need files at runtime. The
executable can contain source text and absolute build paths.

Small functions that return arithmetic expressions over parameters and numeric
constants can ship with VM bytecode and position-independent x86-64 or ARM64
machine code. For example, `const scale = (x, y) => (x + 3) * y` qualifies.
Native calls check for numeric arguments. Other inputs use the VM's JavaScript
semantics. Other functions use the normal tiering policy. Run with
`LUMEN_TIER=bytecode` or `LUMEN_TIER=interp` to disable native execution.
The default build appends a payload to the launcher. It does not handle signing.

#### Whole-program native builds

```sh
./target/release/lumen-cli build --compile --native app.mjs -o app
```

With `--native`, Lumen generates Rust functions for application bodies and
uses Cargo to compile and link a release executable. The executable can run
without Cargo or the Lumen source tree.

This mode is experimental. For every statement and expression in the bundled
program, the compiler emits Rust code or selects a native JavaScript operation
at build time. Simple programs use direct Rust control flow. Programs that
need full JavaScript activation records also embed syntax and binding metadata.
The module linker, closures and coroutines use that metadata to preserve
JavaScript semantics. Runtime operations such as iterator cleanup and class
initialization call the compiled functions for nested expressions through a
link table. These indirect calls and dynamic JavaScript operations have a cost.

Eligible functions use Rust locals for uncaptured bindings. For simple
numeric functions, an argument check selects unboxed doubles. Masked loops
can also use integers when the compiler proves the arithmetic stays exact.
Named property accesses cache object shapes, and simple field methods check
the receiver and property descriptor before accessing an own field directly.
In linked programs, eligible strict methods and their callers pass the receiver
and arguments directly to compiled code. Method lookup still happens before
argument evaluation on each call. Functions that need a full scope, including
those that capture local variables or use `arguments`, keep that scope.
For small numeric methods, the compiler can inline the arithmetic at the
call site. It checks the selected method and uses receiver and prototype
shapes to validate field reads. A getter, proxy, or nonnumeric input sends
the call through normal dispatch using the already evaluated arguments.
For a bounded numeric loop with one indexed method call per iteration,
Lumen can keep the counter and accumulator in native variables. It reads
ordinary array elements directly and caches the selected method and numeric
fields for up to four indices during that invocation. This requires a loop
that can run without calling user code. Holes, accessors, and proxies retain
normal JavaScript lookup.
For a loop such as `for (const n of items) counter.add(n)`, the native
compiler can combine repeated numeric field updates when `items` is a dense
integer array with the standard iterator. The loop checks the current method
and field once and preserves the order of the arithmetic.
If a check fails, the compiled program uses the general JavaScript operations.

Both ES modules and CommonJS entries can use async functions, generators,
classes, destructuring, default and rest parameters, spread, optional chains,
and dynamic imports. ES modules also support top-level `await`. Code supplied
to `eval` or `Function` and dependencies first discovered at runtime use
the normal engine tiers. The parser and platform limits of regular Lumen apply.

To compare startup and warmed execution with Node and Bun, build the CLI with
`cargo build --release -p lumen-cli`, then run `node scripts/bench-aot.mjs`.
The suite measures an array loop separately from a call site that alternates
between two classes. The driver checks results, rotates execution order, and writes
raw samples and medians to stdout as JSON. Set `BUN` to the Bun executable if
it is outside your PATH.

#### Cross-compilation

```sh
./target/release/lumen-cli build --compile app.mjs \
  --target aarch64-unknown-linux-musl -o app-arm64
./target/release/lumen-cli build --compile --native app.mjs \
  --target aarch64-unknown-linux-musl -o app-arm64-native
```

`--target` builds a launcher and runtime for the requested Rust target. Without
`--native`, the target executable embeds the parsed graph and portable VM
instructions and can tier up on the destination CPU. Build-time module
resolution and absolute paths still refer to the build machine.

Both flags require Cargo, a matching Lumen source checkout, and the standard
library and linker for the selected target. Use Cargo's normal target linker
configuration. For example, a GNU Linux ARM64 cross build can use
`CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=aarch64-linux-gnu-gcc`.
Linux GNU and musl and macOS accept x86-64 and ARM64 triples. Windows accepts
x86-64 GNU and MSVC triples. Platform SDK and signing requirements still apply.

The CLI locates `crates/lumen-runtime` in its original checkout. Set
`LUMEN_RUNTIME_DIR` to that directory in a matching checkout for a relocated
CLI. Set `LUMEN_BUILD_DIR` to override the Cargo cache under `target/standalone`.
The first build compiles the runtime dependencies and can take several minutes.

### Engine shell

The engine also ships a minimal standalone shell (the test262 host, no runtime/host APIs):

```sh
cargo build --release -p lumen --bin lumen
./target/release/lumen file.js [more.js ...]
```

For allocation-heavy workloads on Linux x86-64, the standalone shell can
use the runtime's `mimalloc` backend. This requires a C compiler. It can
reduce the cost of recycling large object graphs during garbage collection,
but small, short-lived workloads can run slower. The library leaves the
choice of global allocator to its embedder.

```sh
cargo build --release -p lumen --bin lumen --features linux-x64-allocator
```

For the standalone engine on Linux x86-64, `bash scripts/build-profiled-engine.sh`
builds `target/profiled-engine/lumen` using compiler profile-guided optimization.
It requires Node and LLVM tools matching rustc. Set `LLVM_PROFDATA` to the path
of `llvm-profdata` when using a toolchain outside rustup. Training uses the
local engine benchmarks, including the focused JIT scripts. Use the external
eight-workload suite below for an independent measurement.

### Runtime performance

The profiled CLI build trains on generated parsing and module workloads,
engine benchmarks, and filesystem and hashing operations. Vite, Rollup,
esbuild, and the benchmark app are excluded. Build logs, training results,
and the compiler profile stay in the output directory.

To compare the profiled CLI with Node and Bun, put Bun on PATH or set
`BUN_BIN` to its absolute path. Omit `--lumen` to measure the Cargo build.

```sh
npm ci --prefix examples/vite-app
node scripts/bench-vite.mjs --lumen target/profiled-cli/lumen-cli --require-parity --out target/warm.json
node scripts/bench-vite.mjs --lumen target/profiled-cli/lumen-cli --require-parity --cold-cache --out target/cold.json
```

Linux x86-64 fibers run generators and interpreted async functions on the
driver thread. Each stack reserves 64 MiB of virtual address space and commits
pages on demand. The pool retains up to eight completed stacks per thread.
As with the worker backend, abandoning a suspended coroutine retains its
stack and captures until process exit. The allocator can also use more
resident memory, particularly with Linux transparent huge pages.

Use `cargo build --release -p lumen-cli --no-default-features` to restore the
standard-library allocator and pooled worker threads. To build a Linux
x86-64 CLI that defaults to bytecode, use `--features bytecode-default`.

See the [locked Vite comparison](benchmarks/vite-profiled-2026-11-20/README.md)
for measured build times, memory costs, validation limits, and reproduction commands.

## Conformance

```sh
scripts/test262-clone.sh    # one-time: clone the suite into ./test262
scripts/run-test262.sh      # run it (see crates/test262-runner for env knobs)
LUMEN_TIER=jit scripts/run-test262.sh    # same suite against the compiled tiers
```

On native Windows, use PowerShell and a Windows Rust toolchain. The runner starts
worker executables directly, retaining its counting allocator and per-test timeout
(the Unix shell's address-space limit is unavailable on Windows):

```powershell
git clone --depth 1 https://github.com/tc39/test262.git test262
$env:TEST262 = (Resolve-Path test262).Path
cargo build --release -p test262-runner
.\target\release\test262-runner.exe built-ins/Math/abs
```

The execution tiers are also held together by a differential fuzzer: every generated program
runs in all three tiers, which must agree on the completion value, thrown errors, the
observable side-effect trace, and final global state. Divergences are delta-minimized into a
regression corpus that replays on every run.

```sh
cargo run --release -p lumen-difftest -- --count 2000
```

## Benchmarks

To compare warmed numeric loops, calls and field updates with V8, run the same
scripts in the release shell and Node. Check that the checksums match. The
tier-up benchmark separately times 400 functions crossing Lumen's default
call threshold. Run it without tier overrides.

```sh
cargo build --release -p lumen --bin lumen
for engine in target/release/lumen node; do
    "$engine" crates/lumen/benches/numeric_loops.js
    "$engine" crates/lumen/benches/jit_hot_paths.js
    "$engine" crates/lumen/benches/jit_names_calls.js
    "$engine" crates/lumen/benches/jit_regions.js
    "$engine" crates/lumen/benches/jit_array_regions.js
    "$engine" crates/lumen/benches/jit_scalar_regions.js
done
target/release/lumen crates/lumen/benches/jit_tier_up.js
```

For the [js-engine-benchmark](https://github.com/ahaoboy/js-engine-benchmark)
comparison, run `node scripts/bench-js-engine.mjs target/release/lumen node`.
This downloads the eight workloads and driver at a pinned revision and runs
the same combined script on each engine with a 15-minute timeout. To use a
local checkout instead, set `JS_ENGINE_BENCHMARK_DIR` to its root. Compare
scores on the same machine. The public Ubuntu leaderboard uses its own hardware.

On x86-64 and ARM64 across Linux, macOS and Windows, the graph JIT can
trace a method loop over private objects.
It records branches and object addresses, then emits native code that runs
the loop on a fresh graph for every call. A failed guard discards the private
graph and falls back to ordinary execution. To isolate the cost of tracing,
compare `scripts/run-v8bench.sh richards` with
`LUMEN_JIT_NO_TRACE=1 scripts/run-v8bench.sh richards` on the same build.

On x86-64, functions with 128–8,192 bytecode operations that cross the call
threshold can run in the bytecode VM while a worker emits machine code. The
JavaScript thread installs the result on a later call. Functions compiled on
their first call because they contain loops stay synchronous, as does
`--tier-threshold=0`.

For warm Map/Set build and lookup scaling at 100, 1,000, and 10,000 keys, run
`cargo bench -p lumen --bench collections`. Functions are defined once and reused
across samples; the small invocation expression still passes through `Engine::eval`.

```sh
scripts/run-v8bench.sh      # classic V8 suite (v8-v7) on lumen; downloads on first run
scripts/bench-compare.sh    # same suite on node + bun + lumen, as a markdown table

git clone https://github.com/chromium/octane.git ../octane   # one-time: Octane checkout
scripts/run-octane.sh                    # full Octane suite
scripts/run-octane.sh richards crypto    # selected benchmarks

git clone https://github.com/v8/web-tooling-benchmark ../web-tooling-benchmark   # one-time: checkout
(cd ../web-tooling-benchmark && npm install)                                     # one-time: build dist/cli.js
scripts/run-web-tooling.sh                    # full suite (babel, terser, acorn, etc.)
scripts/run-web-tooling.sh --only babel       # rebuild dist/cli.js for one selected benchmark
WEB_TOOLING_BENCHMARK_DIR=/path/to/web-tooling-benchmark scripts/run-web-tooling.sh --only terser
```

Octane is expected at `../octane` by default; set `OCTANE=/path/to/octane` to override.

Web Tooling Benchmark is expected at `../web-tooling-benchmark` by default;
set `WEB_TOOLING_BENCHMARK_DIR=/path/to/web-tooling-benchmark` to override. The
upstream CLI bundle does not support runtime benchmark selection; `--only <name>`
rebuilds `dist/cli.js` in that checkout with webpack's build-time selector
(`npx webpack --env.only=<name>`) before running lumen. The full suite is a
many-hours run on current lumen builds; prefer `--only <name>` while iterating.

### ARES-6

```sh
# one-time: provide an ARES-6 checkout outside this repo
# the default lookup is the sibling ../ARES-6; ARES6=... overrides it
scripts/run-ares6.sh                    # full ARES-6 suite
scripts/run-ares6.sh air basic          # selected workloads: air, basic, babylon, ml
ARES6=/path/to/ARES-6 scripts/run-ares6.sh babylon ml
```

ARES-6 sources are not vendored here. The runner expects a checkout at `../ARES-6` by default; set `ARES6=/path/to/ARES-6` to point at another checkout.

The reported `summary:` is the ARES-6 geomean in milliseconds, so lower is better. A selected run reports a partial geomean over only the selected workloads, which is useful for local iteration but is not the official full-suite ARES-6 score. If a workload fails, or if the expected metric and completion lines are missing, `scripts/run-ares6.sh` exits nonzero instead of hiding the failure.

Expect the full suite to take a long time on the current tree-walking engine; use selected workloads for quicker local checks.
