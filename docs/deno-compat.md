# Deno namespace compatibility

The [inventory](deno-inventory.md) tracks the [Deno API reference](https://docs.deno.com/api/deno/)
against Deno 2.5.6 on Linux x86-64. By default Lumen exposes no Deno namespace
in CommonJS, ES modules, CLI evaluation or module workers. Both
`typeof Deno === "undefined"` and `!("Deno" in globalThis)` hold in all four.
Use `lumen-cli --deno app.mjs arg` or `lumen-cli --deno -e 'console.log(Deno.args)' arg`
to opt in. Include [the declarations](../types/deno.d.ts) only for these programs.
Workers inherit the entry arguments and receive their own arrays. In eval mode
the first `--` separates positional arguments from flag-like arguments.
`Deno.version.deno` identifies the compatibility target. `Deno.version.lumen`
reports the actual runtime. Lumen does not embed V8 or the TypeScript compiler,
so those fields are absent. Build fields come from the Lumen compilation target.

| Status | Coverage |
| --- | --- |
| Supported | `Deno.args`, `Deno.build` with `--deno` |
| Partial | `Deno.version` with `--deno` |
| Missing | Other inventory entries and types. |
| Deliberately unsupported | No exclusions have been decided. |

The inventory groups public exports from `deno types` and own property names
from Deno's default main module and module worker. An experimental entry has
an experimental or unstable annotation on its declaration or enclosing namespace.
An unmarked entry may include experimental overloads. Runtime-only names can be
internal. Nested declarations are listed without invoking getters. Class members
and platform behavior are outside this export-level comparison.

## Implementation areas

- [Global exposure and runtime information](https://github.com/lucid-softworks/lumen/issues/838)
  cover feature detection, arguments, version and build information. Other globals include cwd, exit, signals and errors.
- [Environment, file reads and permissions](https://github.com/lucid-softworks/lumen/issues/839)
  need scoped access checks and error types. File handles, sync and async writes,
  standard streams and terminals also remain missing.
- [The tracker](https://github.com/lucid-softworks/lumen/issues/487) covers Command
  and subprocess streams, DNS, TCP, TLS, HTTP and WebSocket upgrades, test and bench
  registration, FFI, KV, cron and tooling. A Linux property check cannot establish
  behavior for Windows console APIs or Unix sockets on other systems.

## Reproduce

With Node and Deno 2.5.6 on PATH, run from the repository root.

```sh
cargo build --locked -p lumen-cli
node scripts/deno-compat.mjs
```

Set DENO and LUMEN to absolute executable paths to override the defaults.
Use `--write` to regenerate the inventory and review the diff. The comparison
asserts the current baseline. When implementing a symbol, add behavior tests
and update its status alongside the presence checks.

| Operation | Deno without grants | Deno with fixture grants | Lumen |
| --- | --- | --- | --- |
| Read one environment variable | NotCapable | fixture value | ReferenceError |
| Read a text file synchronously | NotCapable | file contents | ReferenceError |
| Read a missing file synchronously | NotCapable | NotFound | ReferenceError |

The script disables Deno prompts and grants only the temporary directory and
one test variable in the successful run. Lumen fails during name resolution,
before any permission check. This comparison makes no claim about resource
isolation through other Lumen APIs.
