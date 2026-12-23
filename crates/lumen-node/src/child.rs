//! `node:child_process` over `std::process::Command` — spawning real OS subprocesses (no native
//! addon needed; the child is a separate process lumen just pipes to). Long-running children stream
//! via one-shot `read`/`write`/`wait` ops that run on *dedicated* threads (CompletionSender), since
//! child stdio can block for an unbounded time and must not pin a shared pool worker; plus a
//! synchronous `execSync` for the `*Sync` APIs.
//!
//! Handles live in a [`ChildRegistry`] in OpState, wrapped in `Arc<Mutex<>>` so the worker threads
//! can read/write them. `kill` sends SIGKILL (std can't send arbitrary signals).

use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};

use lumen_host::{ops, CompletionSender, Ctx, OpDecl, TaskId, TaskRegistry, Value};

/// Child streams share the same read and write ops for pipes and Unix sockets.
type ReadStream = Arc<Mutex<Option<Reader>>>;

type Reader = Box<dyn Read + Send>;
type Writer = Box<dyn Write + Send>;
type WriteStream = Arc<Mutex<Option<Writer>>>;

struct ChildProc {
    child: Arc<Mutex<Child>>,
    stdin: WriteStream,
    ipc_read: ReadStream,
    ipc_write: WriteStream,
    stdout: ReadStream,
    stderr: ReadStream,
    // stdin, stdout, stderr IPC and the child process have independent event-loop references.
    refs: [ChildRef; 5],
}

const PROCESS: usize = 3;

// Each stream issues at most one read or write at a time; wait is issued once.
#[derive(Clone, Copy, Default)]
struct ChildRef {
    unref: bool,
    task: Option<TaskId>,
}

#[derive(Default)]
pub struct ChildRegistry {
    next: u32,
    procs: HashMap<u32, ChildProc>,
}

pub const CHILD_OPS: &[OpDecl] = ops![
    "spawn" (7) => op_spawn,
    "read" (4) => op_read,
    "write" (5) => op_write,
    "wait" (3) => op_wait,
    "setRef" (3) => op_set_ref,
    "kill" (2) => op_kill,
    "closeStdin" (2) => op_close_stdin,
    "execSync" (6) => op_exec_sync,
];

// ---- helpers ----------------------------------------------------------------------------------

fn read_string_array(ctx: &mut Ctx, v: &Value) -> Result<Vec<String>, Value> {
    let mut out = Vec::new();
    if v.as_obj().is_none() {
        return Ok(out);
    }
    let len = match ctx.get_member(v, "length") {
        Ok(Value::Num(n)) => n as usize,
        _ => return Ok(out),
    };
    for i in 0..len {
        let el = ctx
            .get_member(v, &i.to_string())
            .unwrap_or(Value::Undefined);
        out.push(ctx.coerce_string(&el)?.to_string());
    }
    Ok(out)
}

/// `["pipe"|"inherit"|"ignore", ...]` → the Stdio for one fd.
fn stdio_for(name: &str) -> Stdio {
    match name {
        "inherit" => Stdio::inherit(),
        "ignore" => Stdio::null(),
        _ => Stdio::piped(),
    }
}

fn opt_string(ctx: &mut Ctx, v: Option<&Value>) -> Option<String> {
    match v {
        Some(Value::Str(s)) => Some(s.to_string()),
        Some(v) if !matches!(v, Value::Undefined | Value::Null) => {
            ctx.coerce_string(v).ok().map(|s| s.to_string())
        }
        _ => None,
    }
}

fn apply_environment(ctx: &mut Ctx, command: &mut Command, env_pairs: &Value) -> Result<(), Value> {
    // env: an array of [k, v] pairs *replaces* the environment (Node semantics); absent = inherit.
    if env_pairs.as_obj().is_some() {
        if let Ok(Value::Num(n)) = ctx.get_member(env_pairs, "length") {
            command.env_clear();
            for i in 0..(n as usize) {
                let pair = ctx
                    .get_member(env_pairs, &i.to_string())
                    .unwrap_or(Value::Undefined);
                let k = ctx.get_member(&pair, "0").unwrap_or(Value::Undefined);
                let v = ctx.get_member(&pair, "1").unwrap_or(Value::Undefined);
                command.env(
                    ctx.coerce_string(&k)?.to_string(),
                    ctx.coerce_string(&v)?.to_string(),
                );
            }
        }
    }
    Ok(())
}

fn command_args(command: &mut Command, args: &[String], verbatim: Option<&Value>) {
    // cmd /s /c consumes the outer quotes itself. CRT escaping changes their meaning.
    #[cfg(windows)]
    if matches!(verbatim, Some(Value::Bool(true))) {
        use std::os::windows::process::CommandExt;
        for arg in args {
            command.raw_arg(arg);
        }
        return;
    }
    #[cfg(not(windows))]
    let _ = verbatim;
    command.args(args);
}

fn build_command(
    ctx: &mut Ctx,
    cmd: &str,
    args: &[Value],
) -> Result<(Command, [String; 3]), Value> {
    let arg_list = read_string_array(ctx, args.get(1).unwrap_or(&Value::Undefined))?;
    let cwd = opt_string(ctx, args.get(2));
    let env_pairs = args.get(3).cloned().unwrap_or(Value::Undefined);
    let stdio = read_string_array(ctx, args.get(4).unwrap_or(&Value::Undefined))?;

    let mut command = Command::new(cmd);
    command_args(&mut command, &arg_list, args.get(7));
    if let Some(cwd) = cwd {
        command.current_dir(cwd);
    }
    apply_environment(ctx, &mut command, &env_pairs)?;
    let s = |i: usize| stdio.get(i).cloned().unwrap_or_else(|| "pipe".to_string());
    Ok((command, [s(0), s(1), s(2)]))
}

// ---- ops --------------------------------------------------------------------------------------

/// `(cmd, argsArray, cwd, envPairsOrNull, stdioArray, ipcFd, serialization) -> { childId, pid }`.
fn op_spawn(ctx: &mut Ctx, _t: Value, args: &[Value]) -> Result<Value, Value> {
    let cmd = ctx
        .coerce_string(args.first().unwrap_or(&Value::Undefined))?
        .to_string();
    let (mut command, stdio) = build_command(ctx, &cmd, args)?;
    command
        .stdin(stdio_for(&stdio[0]))
        .stdout(stdio_for(&stdio[1]))
        .stderr(stdio_for(&stdio[2]));

    let fd = args.get(5).and_then(Value::as_num_opt).unwrap_or(-1.0);
    let (ipc_read, ipc_write): (Option<Reader>, Option<Writer>) = if fd >= 0.0 {
        #[cfg(not(unix))]
        return Err(ctx.make_error("Error", "spawn IPC requires Unix"));
        #[cfg(unix)]
        {
            if !(3.0..=1023.0).contains(&fd) {
                return Err(ctx.make_error("RangeError", "invalid IPC descriptor"));
            }
            let mode = opt_string(ctx, args.get(6)).unwrap_or_else(|| "json".into());
            command
                .env("NODE_CHANNEL_FD", (fd as usize).to_string())
                .env("NODE_CHANNEL_SERIALIZATION_MODE", mode);
            let mut modes = vec![String::new(); fd as usize - 2];
            *modes.last_mut().unwrap() = "pipe".into();
            let mut pipes = unix_pipes::prepare(&mut command, &modes, true)
                .map_err(|e| ctx.make_error("Error", e.to_string()))?;
            let socket = pipes.pop().flatten().expect("requested IPC pipe");
            let reader = socket
                .try_clone()
                .map_err(|e| ctx.make_error("Error", e.to_string()))?;
            (
                Some(Box::new(reader)),
                Some(Box::new(unix_pipes::Channel(socket))),
            )
        }
    } else {
        (None, None)
    };
    let mut child = command
        .spawn()
        .map_err(|e| ctx.make_error("Error", format!("spawn {cmd}: {e}")))?;
    drop(command);
    let pid = child.id();
    let stdout: Option<Reader> = child.stdout.take().map(|s| Box::new(s) as _);
    let stderr: Option<Reader> = child.stderr.take().map(|s| Box::new(s) as _);
    let proc = ChildProc {
        stdin: Arc::new(Mutex::new(child.stdin.take().map(|s| Box::new(s) as _))),
        ipc_read: Arc::new(Mutex::new(ipc_read)),
        ipc_write: Arc::new(Mutex::new(ipc_write)),
        stdout: Arc::new(Mutex::new(stdout)),
        stderr: Arc::new(Mutex::new(stderr)),
        child: Arc::new(Mutex::new(child)),
        refs: [ChildRef::default(); 5],
    };
    let reg = ctx
        .host_mut::<ChildRegistry>()
        .expect("child registry installed");
    let id = reg.next;
    reg.next += 1;
    reg.procs.insert(id, proc);

    let o = Value::Obj(ctx.new_object());
    let _ = ctx.set_member(&o, "childId", Value::Num(id as f64));
    let _ = ctx.set_member(&o, "pid", Value::Num(pid as f64));
    Ok(o)
}

fn take_resolve_reject(
    ctx: &mut Ctx,
    res: Option<&Value>,
    rej: Option<&Value>,
) -> Result<(Value, Value), Value> {
    match (res, rej) {
        (Some(r), Some(j)) if r.is_callable() && j.is_callable() => Ok((r.clone(), j.clone())),
        _ => Err(ctx.make_error("TypeError", "child op expects (resolve, reject)")),
    }
}

/// Child stdio blocks for an unbounded time, so it runs on dedicated threads (via CompletionSender)
/// rather than the shared pool — otherwise a long-lived child (e.g. an esbuild service) would pin
/// pool workers for its whole lifetime and starve everything else.
fn completions(ctx: &mut Ctx) -> CompletionSender {
    ctx.op_state()
        .get::<CompletionSender>()
        .expect("runtime installs the completion sender")
        .clone()
}

/// `(childId, which, resolve, reject)` — read a chunk from stdout (which=1) or stderr (which=2).
/// Resolves with a Uint8Array, or `null` at EOF.
fn op_read(ctx: &mut Ctx, _t: Value, args: &[Value]) -> Result<Value, Value> {
    let child_id = args.first().and_then(Value::as_num_opt).unwrap_or(0.0) as u32;
    let which = args.get(1).and_then(Value::as_num_opt).unwrap_or(1.0) as u32;
    let (resolve, reject) = take_resolve_reject(ctx, args.get(2), args.get(3))?;

    let handle = ctx
        .host_mut::<ChildRegistry>()
        .and_then(|r| r.procs.get(&child_id))
        .map(|p| {
            if which == 4 {
                p.ipc_read.clone()
            } else if which == 2 {
                p.stderr.clone()
            } else {
                p.stdout.clone()
            }
        })
        .ok_or_else(|| ctx.make_error("Error", "child: unknown process"))?;

    let reg = ctx.host_mut::<TaskRegistry>().expect("registry");
    let id = reg.register(resolve, Some(reject), decode_read);
    track_child_task(
        ctx,
        child_id,
        match which {
            4 => 4,
            2 => 2,
            _ => 1,
        },
        id,
    );
    completions(ctx).run_blocking(id, move || {
        let mut guard = handle.lock().expect("stream lock");
        let result: Result<Vec<u8>, String> = match guard.as_mut() {
            Some(stream) => {
                let mut buf = vec![0u8; 65536];
                match stream.read(&mut buf) {
                    Ok(0) => {
                        guard.take();
                        Ok(Vec::new())
                    }
                    Ok(n) => {
                        buf.truncate(n);
                        Ok(buf)
                    }
                    Err(e) => Err(format!("read: {e}")),
                }
            }
            None => Ok(Vec::new()),
        };
        Box::new(result)
    });
    Ok(Value::Undefined)
}

fn decode_read(ctx: &mut Ctx, payload: Box<dyn std::any::Any + Send>) -> Result<Vec<Value>, Value> {
    match *payload
        .downcast::<Result<Vec<u8>, String>>()
        .expect("read payload")
    {
        Ok(bytes) if bytes.is_empty() => Ok(vec![Value::Null]), // EOF
        Ok(bytes) => Ok(vec![ctx.make_uint8array(&bytes)?]),
        Err(e) => Err(ctx.make_error("Error", e)),
    }
}

/// `(childId, bytes, resolve, reject)` — write to the child's stdin.
fn op_write(ctx: &mut Ctx, _t: Value, args: &[Value]) -> Result<Value, Value> {
    let child_id = args.first().and_then(Value::as_num_opt).unwrap_or(0.0) as u32;
    let data = ctx
        .typed_array_bytes(args.get(1).unwrap_or(&Value::Undefined))
        .ok_or_else(|| ctx.make_error("TypeError", "child write expects bytes"))?;
    let (resolve, reject) = take_resolve_reject(ctx, args.get(2), args.get(3))?;

    let handle = ctx
        .host_mut::<ChildRegistry>()
        .and_then(|r| r.procs.get(&child_id))
        .map(|p| {
            if matches!(args.get(4), Some(Value::Bool(true))) {
                p.ipc_write.clone()
            } else {
                p.stdin.clone()
            }
        })
        .ok_or_else(|| ctx.make_error("Error", "child: unknown process"))?;

    let id = ctx.host_mut::<TaskRegistry>().expect("registry").register(
        resolve,
        Some(reject),
        decode_write,
    );
    // Like a libuv write request, an in-flight write keeps the loop alive until its
    // callback settles, independently of whether the idle stdin handle is ref'd.
    completions(ctx).run_blocking(id, move || {
        let mut guard = handle.lock().expect("stdin lock");
        let result = guard
            .as_mut()
            .map(|stdin| stdin.write_all(&data).and_then(|()| stdin.flush()));
        Box::new(result)
    });
    Ok(Value::Undefined)
}

fn decode_write(
    ctx: &mut Ctx,
    payload: Box<dyn std::any::Any + Send>,
) -> Result<Vec<Value>, Value> {
    match *payload
        .downcast::<Option<io::Result<()>>>()
        .expect("write payload")
    {
        Some(Ok(())) => Ok(vec![]),
        Some(Err(e)) => {
            let err = ctx.make_error("Error", format!("write: {e}"));
            if e.kind() == io::ErrorKind::BrokenPipe {
                let _ = ctx.set_member(&err, "code", Value::str("EPIPE"));
            }
            Err(err)
        }
        None => Err(ctx.make_error("Error", "child stdin is closed")),
    }
}

/// `(childId, resolve, reject)` — wait for exit; resolves with the exit code (or null if signaled).
fn op_wait(ctx: &mut Ctx, _t: Value, args: &[Value]) -> Result<Value, Value> {
    let child_id = args.first().and_then(Value::as_num_opt).unwrap_or(0.0) as u32;
    let (resolve, reject) = take_resolve_reject(ctx, args.get(1), args.get(2))?;
    let handle = ctx
        .host_mut::<ChildRegistry>()
        .and_then(|r| r.procs.get(&child_id))
        .map(|p| p.child.clone())
        .ok_or_else(|| ctx.make_error("Error", "child: unknown process"))?;

    let reg = ctx.host_mut::<TaskRegistry>().expect("registry");
    let id = reg.register(resolve, Some(reject), decode_exit);
    track_child_task(ctx, child_id, PROCESS, id);
    completions(ctx).run_blocking(id, move || {
        // Poll try_wait(), releasing the child lock between checks, so `kill()` can acquire it (a
        // blocking wait() would hold the lock for the child's whole life and deadlock kill).
        let result: Result<std::process::ExitStatus, String> = loop {
            {
                match handle.lock().expect("child lock").try_wait() {
                    Ok(Some(status)) => break Ok(status),
                    Ok(None) => {}
                    Err(e) => break Err(e.to_string()),
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        };
        Box::new(result)
    });
    Ok(Value::Undefined)
}

fn decode_exit(ctx: &mut Ctx, payload: Box<dyn std::any::Any + Send>) -> Result<Vec<Value>, Value> {
    match *payload
        .downcast::<Result<std::process::ExitStatus, String>>()
        .expect("exit payload")
    {
        Ok(status) => {
            #[cfg(unix)]
            let signal = std::os::unix::process::ExitStatusExt::signal(&status);
            #[cfg(not(unix))]
            let signal: Option<i32> = None;
            let number = |n: i32| Value::Num(n as f64);
            Ok(vec![
                status.code().map_or(Value::Null, number),
                signal.map_or(Value::Null, number),
            ])
        }
        Err(e) => Err(ctx.make_error("Error", e)),
    }
}

/// A new operation inherits its handle's current state. Completed task IDs are harmless:
/// TaskRegistry ignores them, and the next operation simply replaces the slot.
fn track_child_task(ctx: &mut Ctx, child_id: u32, handle: usize, task: TaskId) {
    if let Some(p) = ctx
        .host_mut::<ChildRegistry>()
        .and_then(|r| r.procs.get_mut(&child_id))
    {
        let state = &mut p.refs[handle];
        state.task = Some(task);
        if state.unref {
            ctx.host_mut::<TaskRegistry>()
                .expect("registry")
                .set_unref(task);
        }
    }
}

/// Toggle just this handle, including any already-pending operation.
fn op_set_ref(ctx: &mut Ctx, _t: Value, args: &[Value]) -> Result<Value, Value> {
    let child_id = args.first().and_then(Value::as_num_opt).unwrap_or(0.0) as u32;
    let handle = args.get(1).and_then(Value::as_num_opt).unwrap_or(-1.0) as i32;
    let unref = matches!(args.get(2), Some(Value::Bool(false)));
    if let Some(state) = ctx
        .host_mut::<ChildRegistry>()
        .and_then(|r| r.procs.get_mut(&child_id))
        .and_then(|p| p.refs.get_mut(handle as usize))
    {
        state.unref = unref;
        if let Some(id) = state.task {
            let reg = ctx.host_mut::<TaskRegistry>().expect("registry");
            if unref {
                reg.set_unref(id);
            } else {
                reg.set_ref(id);
            }
        }
    }
    Ok(Value::Undefined)
}

fn op_kill(ctx: &mut Ctx, _t: Value, args: &[Value]) -> Result<Value, Value> {
    let child_id = args.first().and_then(Value::as_num_opt).unwrap_or(0.0) as u32;
    let signal = args.get(1).and_then(Value::as_num_opt).unwrap_or(15.0) as i32;
    let killed = ctx
        .host_mut::<ChildRegistry>()
        .and_then(|r| r.procs.get(&child_id))
        .map(|p| {
            let mut child = p.child.lock().expect("child lock");
            // Keep the wait task from reaping the child and releasing its PID until delivery.
            if !matches!(child.try_wait(), Ok(None)) {
                return false;
            }
            #[cfg(unix)]
            {
                extern "C" {
                    fn kill(pid: i32, signal: i32) -> i32;
                }
                let pid = child.id() as i32;
                // SAFETY: only target this live child's positive PID, never a process group.
                pid > 0 && unsafe { kill(pid, signal) == 0 }
            }
            #[cfg(not(unix))]
            {
                signal == 0 || child.kill().is_ok()
            }
        })
        .unwrap_or(false);
    Ok(Value::Bool(killed))
}

fn op_close_stdin(ctx: &mut Ctx, _t: Value, args: &[Value]) -> Result<Value, Value> {
    let child_id = args.first().and_then(Value::as_num_opt).unwrap_or(0.0) as u32;
    if let Some(p) = ctx
        .host_mut::<ChildRegistry>()
        .and_then(|r| r.procs.get(&child_id))
    {
        let writer = if matches!(args.get(1), Some(Value::Bool(true))) {
            &p.ipc_write
        } else {
            &p.stdin
        };
        writer.lock().expect("writer lock").take(); // drop → EOF to the child
    }
    Ok(Value::Undefined)
}

fn sync_stdio(ctx: &mut Ctx, name: &str, index: u32) -> Result<Stdio, Value> {
    let Some(raw) = name.strip_prefix("fd:") else {
        return Ok(stdio_for(name));
    };
    let fd = raw
        .parse::<u32>()
        .map_err(|_| ctx.make_error("TypeError", "invalid stdio fd"))?;
    if fd == index {
        return Ok(Stdio::inherit());
    }
    if fd < 3 {
        #[cfg(unix)]
        {
            use std::os::fd::AsFd;
            let copy = match fd {
                0 => std::io::stdin().as_fd().try_clone_to_owned(),
                1 => std::io::stdout().as_fd().try_clone_to_owned(),
                _ => std::io::stderr().as_fd().try_clone_to_owned(),
            };
            return copy
                .map(Stdio::from)
                .map_err(|e| ctx.make_error("Error", e.to_string()));
        }
        #[cfg(not(unix))]
        return Err(ctx.make_error("Error", "redirecting standard descriptors requires Unix"));
    }
    lumen_fs::clone_for_stdio(ctx, fd, index != 0).map(Stdio::from)
}

/// `(cmd, argsArray, inputBytesOrNull, cwd, stdio, envPairs) -> { stdout, stderr, status }`. Synchronous: spawns,
/// writes optional stdin, waits, and captures output — for `execFileSync`/`spawnSync`/`execSync`.
fn op_exec_sync(ctx: &mut Ctx, _t: Value, args: &[Value]) -> Result<Value, Value> {
    let cmd = ctx
        .coerce_string(args.first().unwrap_or(&Value::Undefined))?
        .to_string();
    let arg_list = read_string_array(ctx, args.get(1).unwrap_or(&Value::Undefined))?;
    let input = ctx.typed_array_bytes(args.get(2).unwrap_or(&Value::Undefined));
    let cwd = opt_string(ctx, args.get(3));

    let stdio = read_string_array(ctx, args.get(4).unwrap_or(&Value::Undefined))?;
    let mode = |index: usize| stdio.get(index).map_or("pipe", String::as_str);
    let mut command = Command::new(&cmd);
    apply_environment(ctx, &mut command, args.get(5).unwrap_or(&Value::Undefined))?;
    command_args(&mut command, &arg_list, args.get(6));
    command
        .stdin(sync_stdio(ctx, mode(0), 0)?)
        .stdout(sync_stdio(ctx, mode(1), 1)?)
        .stderr(sync_stdio(ctx, mode(2), 2)?);
    if let Some(cwd) = cwd {
        command.current_dir(cwd);
    }

    let extra_modes = stdio.get(3..).unwrap_or_default();
    #[cfg(unix)]
    let readers = unix_pipes::prepare(&mut command, extra_modes, false)
        .map_err(|e| ctx.make_error("Error", format!("spawn {cmd}: {e}")))?;
    #[cfg(not(unix))]
    let readers: Vec<Option<std::fs::File>> = {
        if extra_modes.iter().any(|mode| mode == "pipe") {
            return Err(ctx.make_error(
                "Error",
                "extra spawnSync pipes are not supported on this platform",
            ));
        }
        (0..extra_modes.len()).map(|_| None).collect()
    };
    // Start drainers before spawning the child: even thread/FD exhaustion cannot
    // strand a child waiting for a reader. The move closure drops command's extra
    // write descriptors before scope joins reader threads, including on failure.
    let (output, extra) = std::thread::scope(move |scope| -> std::io::Result<_> {
        let readers = readers
            .into_iter()
            .map(|reader| {
                reader
                    .map(|mut reader| {
                        std::thread::Builder::new().spawn_scoped(scope, move || {
                            let mut bytes = Vec::new();
                            reader.read_to_end(&mut bytes).map(|_| bytes)
                        })
                    })
                    .transpose()
            })
            .collect::<std::io::Result<Vec<_>>>()?;
        let mut child = command.spawn()?;
        drop(command);
        if let (Some(mut sink), Some(input)) = (child.stdin.take(), input) {
            if let Err(e) = std::thread::Builder::new().spawn_scoped(scope, move || {
                let _ = sink.write_all(&input);
            }) {
                let _ = child.kill();
                let _ = child.wait();
                return Err(e);
            }
        }
        let output = child.wait_with_output()?;
        let extra = readers
            .into_iter()
            .map(|reader| {
                reader
                    .map(|reader| reader.join().expect("extra pipe reader"))
                    .transpose()
            })
            .collect::<std::io::Result<Vec<_>>>()?;
        Ok((output, extra))
    })
    .map_err(|e| {
        let error = ctx.make_error("Error", format!("spawnSync {cmd}: {e}"));
        #[cfg(unix)]
        if let Some(errno) = e.raw_os_error() {
            let _ = ctx.member_set(&error, "errno", Value::Num(-f64::from(errno)));
        }
        let code = match e.kind() {
            std::io::ErrorKind::NotFound => "ENOENT",
            std::io::ErrorKind::PermissionDenied => "EACCES",
            _ => return error,
        };
        let _ = ctx.member_set(&error, "code", Value::Str(code.into()));
        error
    })?;

    let o = Value::Obj(ctx.new_object());
    let stdout = ctx.make_uint8array(&output.stdout)?;
    let stderr = ctx.make_uint8array(&output.stderr)?;
    let _ = ctx.set_member(&o, "stdout", stdout.clone());
    let _ = ctx.set_member(&o, "stderr", stderr.clone());
    if !stdio.is_empty() {
        let mut slots = vec![
            Value::Null,
            if mode(1) == "pipe" {
                stdout
            } else {
                Value::Null
            },
            if mode(2) == "pipe" {
                stderr
            } else {
                Value::Null
            },
        ];
        for bytes in extra {
            slots.push(match bytes {
                Some(bytes) => ctx.make_uint8array(&bytes)?,
                None => Value::Null,
            });
        }
        let array = ctx.make_array(slots);
        let _ = ctx.set_member(&o, "output", array);
    }
    let _ = ctx.set_member(
        &o,
        "status",
        output
            .status
            .code()
            .map(|c| Value::Num(c as f64))
            .unwrap_or(Value::Null),
    );
    Ok(o)
}

// std::process exposes only stdin/stdout/stderr. Give Unix children the same numbered
// descriptors that the caller listed, without patching the parent's descriptor table.
#[cfg(unix)]
mod unix_pipes {
    use std::io;
    use std::net::Shutdown;
    use std::os::fd::AsRawFd;
    use std::os::unix::net::UnixStream;
    use std::os::unix::process::CommandExt;
    use std::process::Command;

    extern "C" {
        fn dup2(old: i32, new: i32) -> i32;
    }

    pub(super) struct Channel(pub UnixStream);

    impl io::Write for Channel {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.write(bytes)
        }
        fn flush(&mut self) -> io::Result<()> {
            self.0.flush()
        }
    }

    impl Drop for Channel {
        fn drop(&mut self) {
            // Wake any outstanding read on the cloned descriptor.
            let _ = self.0.shutdown(Shutdown::Both);
        }
    }

    pub(super) fn prepare(
        command: &mut Command,
        modes: &[String],
        duplex: bool,
    ) -> io::Result<Vec<Option<UnixStream>>> {
        let mut readers = Vec::with_capacity(modes.len());
        let mut writers = Vec::new();
        let mut reserved = Vec::new();
        let last = i32::try_from(modes.len() + 2)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "too many child fds"))?;
        for (i, mode) in modes.iter().enumerate() {
            if mode != "pipe" {
                readers.push(None);
                continue;
            }
            let (reader, mut writer) = UnixStream::pair()?;
            // spawnSync provides no input bytes for extra pipes.
            if !duplex {
                reader.shutdown(Shutdown::Write)?;
            }
            while writer.as_raw_fd() <= last {
                let higher = writer.try_clone()?;
                reserved.push(writer);
                writer = higher;
            }
            readers.push(Some(reader));
            writers.push((writer, 3 + i as i32));
        }
        if !writers.is_empty() {
            // SAFETY: post-fork, only invoke async-signal-safe dup2; all owned handles
            // (and reservations that protect target numbers from std's error pipe) live
            // until spawn returns. Sources above the last target cannot be clobbered.
            unsafe {
                command.pre_exec(move || {
                    let _keep_alive = &reserved;
                    for (src, dst) in &writers {
                        if dup2(src.as_raw_fd(), *dst) < 0 {
                            return Err(io::Error::last_os_error());
                        }
                    }
                    Ok(())
                });
            }
        }
        Ok(readers)
    }
}
