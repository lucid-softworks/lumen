//! Streaming `console`: writes as it is called, replacing the engine's buffered test262
//! console. `log`/`info`/`debug` go to the out sink, `warn`/`error` to the err sink; the
//! sinks live in `OpState` so tests (and later, embedders) can capture them.

use std::io::{ErrorKind, Write};

use lumen_host::{ops, CallbackQueue, Ctx, Extension, OpState, Value};

pub(crate) fn extension() -> Extension {
    Extension {
        name: "console",
        globals: &[],
        namespaces: &[(
            "console",
            ops![
                "log" (0) => op_log,
                "info" (0) => op_log,
                "debug" (0) => op_log,
                "warn" (0) => op_warn,
                "error" (0) => op_error,
                "__reportUncaught" (1) => op_report_uncaught,
            ],
        )],
        state_init: Some(|state: &mut OpState| {
            state.put(ConsoleOut::default());
            state.put(OutputCounts::default());
        }),
        js_init: None,
        js_init_snapshot: None,
    }
}

#[derive(Default)]
pub(crate) struct OutputCounts([u64; 2]);

impl OutputCounts {
    pub(crate) fn get(&self, to_err: bool) -> u64 {
        self.0[usize::from(to_err)]
    }
}

pub(crate) struct OutputErrorHandler(pub Value);

// Both process streams and the native console write to these sinks. Keep
// counters separate from ConsoleOut so embedders can replace the writers.
pub(crate) fn write_output(ctx: &mut Ctx, bytes: &[u8], to_err: bool) -> Value {
    let sinks = ctx
        .host_mut::<ConsoleOut>()
        .expect("console state installed");
    let sink = if to_err {
        &mut sinks.err
    } else {
        &mut sinks.out
    };
    let mut written = 0;
    let result = loop {
        if written == bytes.len() {
            break Ok(());
        }
        match sink.write(&bytes[written..]) {
            Ok(0) => break Err(std::io::Error::from(ErrorKind::WriteZero)),
            Ok(n) => written += n,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => break Err(e),
        }
    };
    // Flush even after a partial write, preserving the first failure.
    let result = result.and(sink.flush());
    ctx.host_mut::<OutputCounts>().unwrap().0[usize::from(to_err)] += written as u64;
    let Err(e) = result else {
        return Value::Null;
    };
    let code = match e.kind() {
        ErrorKind::BrokenPipe => "EPIPE",
        ErrorKind::StorageFull => "ENOSPC",
        ErrorKind::QuotaExceeded => "EDQUOT",
        ErrorKind::FileTooLarge => "EFBIG",
        ErrorKind::PermissionDenied => "EACCES",
        ErrorKind::InvalidInput => "EINVAL",
        ErrorKind::WouldBlock => "EAGAIN",
        ErrorKind::Interrupted => "EINTR",
        #[cfg(unix)]
        _ if e.raw_os_error() == Some(9) => "EBADF",
        _ => "EIO",
    };
    let error = ctx.make_error("Error", format!("write {code}"));
    let _ = ctx.set_member(&error, "code", Value::str(code));
    let _ = ctx.set_member(&error, "syscall", Value::str("write"));
    if let Some(handler) = ctx.host_mut::<OutputErrorHandler>() {
        let cb = handler.0.clone();
        CallbackQueue::enqueue(ctx, cb, vec![Value::Bool(to_err), error.clone()]);
    }
    error
}

/// Where `console` output goes. Default: the process's stdout/stderr.
pub struct ConsoleOut {
    pub out: Box<dyn Write>,
    pub err: Box<dyn Write>,
}

impl Default for ConsoleOut {
    fn default() -> Self {
        ConsoleOut {
            out: Box::new(std::io::stdout()),
            err: Box::new(std::io::stderr()),
        }
    }
}

/// Render one argument roughly the way Node does for the common cases: strings bare, symbols
/// by description, everything else through ToString. Never throws — a value whose `toString`
/// throws prints as its typeof. (A real `util.inspect` is future work.)
fn render(ctx: &mut Ctx, v: &Value) -> String {
    match v {
        Value::Str(s) => s.to_string(),
        Value::Sym(s) => match &s.description {
            Some(d) => format!("Symbol({d})"),
            None => "Symbol()".into(),
        },
        other => match ctx.coerce_string(other) {
            Ok(s) => s.to_string(),
            Err(_) => format!("[{}]", other.type_of()),
        },
    }
}

/// Space-joined arguments, one line, to the chosen sink.
fn write_line(ctx: &mut Ctx, args: &[Value], to_err: bool) -> Result<Value, Value> {
    let parts: Vec<String> = args.iter().map(|a| render(ctx, a)).collect();
    let mut line = parts.join(" ");
    line.push('\n');
    write_output(ctx, line.as_bytes(), to_err);
    Ok(Value::Undefined)
}

fn op_log(ctx: &mut Ctx, _this: Value, args: &[Value]) -> Result<Value, Value> {
    write_line(ctx, args, false)
}

fn op_warn(ctx: &mut Ctx, _this: Value, args: &[Value]) -> Result<Value, Value> {
    write_line(ctx, args, true)
}

fn op_error(ctx: &mut Ctx, _this: Value, args: &[Value]) -> Result<Value, Value> {
    write_line(ctx, args, true)
}

/// `reportError`'s default report (after the global `onerror` declined to suppress): the same
/// `Uncaught <error>` line on the error sink that an uncaught loop-callback error produces.
fn op_report_uncaught(ctx: &mut Ctx, _this: Value, args: &[Value]) -> Result<Value, Value> {
    let e = args.first().cloned().unwrap_or(Value::Undefined);
    let text = describe_error(ctx, &e);
    write_err_line(ctx, format!("Uncaught {text}"));
    Ok(Value::Undefined)
}

/// [`render`] for hosts above the runtime (the REPL prints results with it).
pub fn render_value(ctx: &mut Ctx, v: &Value) -> String {
    render(ctx, v)
}

/// `"TypeError: boom"` for an Error object, else the rendered value — for uncaught reports.
pub fn describe_error(ctx: &mut Ctx, error: &Value) -> String {
    let mut text = error_summary(ctx, error);
    ctx.append_file_diagnostic(error, &mut text);
    text
}

fn error_summary(ctx: &mut Ctx, error: &Value) -> String {
    if error.as_obj().is_some() {
        let name = ctx
            .get_member(error, "name")
            .ok()
            .filter(|v| !matches!(v, Value::Undefined))
            .map(|v| render(ctx, &v));
        let message = ctx
            .get_member(error, "message")
            .ok()
            .filter(|v| !matches!(v, Value::Undefined))
            .map(|v| render(ctx, &v));
        if let Some(name) = name {
            return match message {
                Some(m) if !m.is_empty() => format!("{name}: {m}"),
                _ => name,
            };
        }
    }
    render(ctx, error)
}

/// A line straight to the err sink (uncaught-exception reports, not `console.error`).
pub(crate) fn write_err_line(ctx: &mut Ctx, mut line: String) {
    line.push('\n');
    write_output(ctx, line.as_bytes(), true);
}
