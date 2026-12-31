# Running isolated JavaScript from Rust

The experimental `lumen-sandbox` workspace crate runs each script in a fresh
process on Linux (x86-64 or ARM64), macOS or 64-bit Windows. A setup failure stops the
request. The regular CLI, `Engine::eval`, and Node's `vm` keep their existing
behavior.

## Install the worker

Build with `cargo build --release -p lumen-sandbox`. Add `crates/lumen-sandbox`
as a path dependency in your Rust host. Supply the host with a trusted absolute
path to the matching executable. Launch it through the library so the supervisor
can enforce the deadline and authorize calls.

- **Linux (x86-64 or ARM64)** requires seccomp filters, `close_range` (Linux 5.9 or newer)
  and a mounted `/proc`. Install `target/release/lumen-sandbox`.
- **macOS** requires a worker signed with the supplied App Sandbox entitlement.
  The worker checks the entitlement on startup. Use a dedicated signing identifier
  and keep the worker's container free of secrets. For a local build, sign before
  installing the binary. Use your distribution identity when shipping.

  ```sh
  app=target/release/LumenSandbox.app
  mkdir -p "$app/Contents/MacOS"
  cp crates/lumen-sandbox/Info.plist "$app/Contents/"
  cp target/release/lumen-sandbox "$app/Contents/MacOS/"
  codesign --force --sign - --generate-entitlement-der \
    --entitlements crates/lumen-sandbox/sandbox.entitlements "$app"
  ```

  Install the entire bundle. Use the absolute path to
  `LumenSandbox.app/Contents/MacOS/lumen-sandbox` as the worker path.

- **64-bit Windows 10 or later** requires permission to create AppContainer
  profiles and nested jobs. Install `target\release\lumen-sandbox.exe` where
  AppContainers can read and execute it. For a private build directory you can
  grant the All Application Packages group read and execute access to just
  the worker. Keep the executable and its directory protected from modification.

  ```powershell
  icacls.exe target\release\lumen-sandbox.exe /grant '*S-1-15-2-1:(RX)'
  ```

```rust
use lumen_sandbox::{Error, Limits, Sandbox};
use std::time::Duration;

fn run() -> Result<String, Error> {
    let policy = Limits::default();
    let mut sandbox = Sandbox::new("/opt/lumen/bin/lumen-sandbox", policy);
    sandbox.expose("upper", |text| Ok(text.to_ascii_uppercase()));
    let request = Limits {
        wall_time: Duration::from_millis(500),
        ..policy
    };
    sandbox.eval(r#"hostCall("upper", "hello")"#, request) // "HELLO"
}
```

## Resource limits

Each worker runs the interpreter with two communication pipes, no runtime
extensions and no JIT. The host clears the inherited environment, passing only
`LOCALAPPDATA` and `SystemRoot` on Windows for AppContainer startup. The worker
removes `LOCALAPPDATA` from its environment before creating the engine or reading
guest input. Isolation and memory accounting depend on the platform.

| Platform | OS isolation | CPU seconds | `address_space_bytes` |
| --- | --- | --- | --- |
| Linux (x86-64 or ARM64) | seccomp syscall allowlist | `RLIMIT_CPU` | Virtual address space including code, stack and heap via `RLIMIT_AS` |
| macOS | App Sandbox without network or user-file entitlements | `RLIMIT_CPU` | Process footprint plus a hard limit on virtual memory growth |
| Windows x64 and ARM64 | Fresh AppContainer with no capabilities and a one-process Job Object | Job user-mode CPU time | Job per-process committed memory |

macOS reserves large virtual ranges at launch. Before reading the script, the
worker subtracts its startup physical footprint from the budget and adds the
remainder to the current virtual size. It sets that ceiling as both the soft and
hard `RLIMIT_AS` for the whole process. This covers new mappings outside Rust's
allocator. The allocator also limits live Rust allocations.

Pages already mapped at startup can become resident without a new mapping.
The supervisor therefore checks the process's physical footprint every 2 ms
and terminates an over-budget worker. Physical memory can briefly exceed the
budget between checks. The virtual address limit is enforced by the kernel.

App Sandbox permits access to the worker's own persistent container and some
system resources. Windows permits resources accessible to AppContainers. The
supervisor requests deletion of each private profile on worker shutdown.
Before evaluation the worker removes the test harness global `$262` and
`ShadowRealm`, which would create a separate interpreter without worker limits.
Linux blocks opening files, creating sockets, spawning threads or processes and
creating executable mappings. Generators and async functions use 8 MiB fiber
stacks on Linux, charged against the address-space limit. Allocation failure
throws or rejects without trying to start a thread. Features requiring forbidden operations can fail
or terminate a worker.

Each request can lower the policy limits. Zero is invalid. Defaults are one
second of CPU time, 128 MiB of memory as defined above and three elapsed seconds.
The wall budget starts after worker creation. At the deadline the watchdog kills
and reaps the worker, including while the worker waits for a callback.

The result is the engine's string rendering of the script completion.
`Error::JavaScript` carries parse errors and uncaught throws. `Error::Timeout`
indicates the wall deadline. `Error::Worker` includes setup and protocol errors,
CPU termination, allocation failure and other abnormal exits. Treat all returned
text as untrusted.

## Host access and deployment

The only bridge is synchronous `hostCall(name, input)`. Both arguments and the
reply are strings. The wire carries UTF-8 with no normalization. Names and inputs
must be well-formed Unicode. A lone UTF-16 surrogate throws a TypeError before
dispatch. Private-use characters round-trip unchanged. The host checks the
exact name on every call. Unknown names and callback errors throw in JavaScript.
An ill-formed script result returns a JavaScript error. Each evaluation allows up to 1,024 calls.
Source, names, arguments, replies and results each have a 1 MiB UTF-8 limit.
Exceeding a protocol limit ends the request.

Only expose operations the guest may perform with arbitrary inputs. Validate
arguments and bound callback time, allocation and side effects in the host.
Callbacks run on the calling thread. Killing the worker cannot interrupt an
in-progress Rust callback or undo its effects, so `eval` can return late.
Callback state can persist across requests even though JavaScript state is discarded.

This isolation layer has not had an independent security audit. Run with least
privilege, limit concurrent evaluations and apply service-wide resource controls
such as cgroups. The limits apply to individual workers and do not cover aggregate
load, host callbacks, kernel vulnerabilities or side channels.
