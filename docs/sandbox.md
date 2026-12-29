# Running isolated JavaScript from Rust

The experimental `lumen-sandbox` workspace crate runs one script per Linux x86-64
process. It requires seccomp filters, `close_range` (Linux 5.9 or newer), and
a mounted `/proc`. Setup failures stop evaluation. Other platforms have no
sandbox API. The regular CLI, `Engine::eval`, and Node's `vm` keep their existing
behavior.

Build the matching worker with `cargo build --release -p lumen-sandbox`. Add
`crates/lumen-sandbox` as a path dependency in your Rust host. Install
`target/release/lumen-sandbox` at a trusted absolute path that guests cannot
modify. Use the library to launch it. Running the worker directly omits the
supervisor and its wall deadline.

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

Each evaluation starts a fresh interpreter with an empty environment and two
pipes. The worker applies limits and a syscall allowlist before reading source.
It has no runtime extensions or JIT. The filter blocks opening files, creating
sockets, spawning processes or threads, and making executable mappings.
Features that need forbidden syscalls can terminate the worker.

For each limit the smaller of the host policy and the request wins. Zero is
invalid. Defaults are one second of CPU time, 128 MiB of virtual address space,
and three seconds of elapsed time.

- Linux `RLIMIT_CPU` counts process CPU time in whole seconds.
- `RLIMIT_AS` covers the entire worker including the executable, stack and heap.
  Allow space for startup. This measures virtual memory, which can exceed resident RAM.
- A host watchdog kills and reaps the worker at the wall deadline, including
  while it waits for a callback. The clock starts after process creation.

The result is the engine's string rendering of the script completion.
`Error::JavaScript` carries parse errors and uncaught throws. `Error::Timeout`
indicates the wall deadline. `Error::Worker` includes setup and protocol errors,
CPU termination, allocation failure and other abnormal exits. Treat all returned
text as untrusted.

## Host access and deployment

The only bridge is synchronous `hostCall(name, input)`. Both arguments and the
reply are strings. The host checks the name on every call. Unknown names and
callback errors throw in JavaScript. Each evaluation allows up to 1,024 calls.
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
