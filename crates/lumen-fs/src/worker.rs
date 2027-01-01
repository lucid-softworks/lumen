//! Split filesystem operations at the realm boundary. Only owned Rust data
//! crosses the queue. Decode results (including new resource ids) on the loop.
use super::*;
use std::io;

type Completion = Box<dyn FnOnce(&mut Ctx) -> Result<Value, Value> + Send>;

fn decode(ctx: &mut Ctx, payload: Box<dyn std::any::Any + Send>) -> Result<Vec<Value>, Value> {
    let finish = *payload
        .downcast::<Completion>()
        .expect("filesystem completion");
    Ok(vec![Value::Null, finish(ctx)?])
}

/// Share the same operation and result conversion with synchronous bindings.
pub fn dispatch<T: Send + 'static>(
    ctx: &mut Ctx,
    callback: Option<Value>,
    work: impl FnOnce() -> T + Send + 'static,
    finish: impl FnOnce(&mut Ctx, T) -> Result<Value, Value> + Send + 'static,
) -> Result<Value, Value> {
    let Some(cb) = callback else {
        return finish(ctx, work());
    };
    let id = TaskRegistry::register(ctx, cb.clone(), Some(cb), decode, "FSREQCALLBACK")?;
    spawn_handle(ctx).spawn_blocking(id, move || {
        let result = work();
        let completion: Completion = Box::new(move |ctx| finish(ctx, result));
        Box::new(completion)
    });
    Ok(Value::Undefined)
}

/// Node passes (callback, operation, fd/path, ...normalized arguments).
pub fn op_file_async(ctx: &mut Ctx, _: Value, args: &[Value]) -> Result<Value, Value> {
    let [cb, Value::Str(op), args @ ..] = args else {
        return Err(ctx.make_error("TypeError", "expected a file operation"));
    };
    let callback = Some(cb.clone());
    let number = |i: usize| args.get(i).and_then(Value::as_num_opt).unwrap_or_default();
    if matches!(&**op, "open" | "writeFile") {
        let path = path_arg(ctx, args, 0)?;
        let (options, read_only) = open_options(ctx, args)?;
        if &**op == "writeFile" {
            let bytes = write_bytes(ctx, args.get(3))?;
            // A whole-file write owns its descriptor. Keep open, write and
            // close in one task, including reporting delayed close failures.
            return dispatch(
                ctx,
                callback,
                move || {
                    let mut file = options.open(&path).map_err(|e| WriteError::Open(path, e))?;
                    let result = if read_only {
                        Err(WriteError::ReadOnly)
                    } else {
                        file.write_all(&bytes).map_err(WriteError::Write)
                    };
                    close_file(file).map_err(WriteError::Close)?;
                    result
                },
                |ctx, result| {
                    result.map_err(|e| match e {
                        WriteError::Open(path, e) => {
                            io_error(ctx, "openSync", &path.to_string_lossy(), e)
                        }
                        WriteError::Write(e) => io_error(ctx, "write", "fd", e),
                        WriteError::Close(e) => close_error(ctx, e),
                        WriteError::ReadOnly => {
                            let error = ctx.make_error("Error", "EBADF: descriptor is read-only");
                            let _ = ctx.member_set(&error, "code", Value::str("EBADF"));
                            error
                        }
                    })?;
                    Ok(Value::Undefined)
                },
            );
        }
        return dispatch(
            ctx,
            callback,
            move || options.open(&path).map_err(|e| (path, e)),
            move |ctx, result| {
                let file = result
                    .map_err(|(path, e)| io_error(ctx, "openSync", &path.to_string_lossy(), e))?;
                Ok(register_file(ctx, file, read_only))
            },
        );
    }
    if &**op == "close" {
        let fd = ctx.coerce_number(args.first().unwrap_or(&Value::Undefined))?;
        let file = take_file(ctx, fd)?;
        return dispatch(
            ctx,
            callback,
            move || close_file(file),
            |ctx, result| {
                result.map_err(|e| close_error(ctx, e))?;
                Ok(Value::Undefined)
            },
        );
    }

    let a = number(1);
    let b = number(2);
    let position = args
        .get(2)
        .and_then(Value::as_num_opt)
        .filter(|n| n.is_finite() && *n >= 0.0)
        .map(|n| n as u64);
    let op = op.to_string();
    let stdin =
        matches!(args.first(), Some(Value::Num(0.0))) && matches!(op.as_str(), "read" | "readFile");
    let mut file = if stdin {
        None
    } else {
        let handle = fd_handle(ctx, args)?;
        if matches!(op.as_str(), "write" | "ftruncate") {
            handle.check_write(ctx)?;
        }
        // A duplicate shares the cursor but owns its lifetime independently
        // of closeSync and removal from the realm's resource table.
        let file = handle
            .file
            .borrow()
            .try_clone()
            .map_err(|e| io_error(ctx, &op, "fd", e))?;
        Some(file)
    };
    let bytes = if op == "write" {
        write_bytes(ctx, args.get(1))?
    } else {
        Vec::new()
    };
    let bigint = matches!(args.get(1), Some(Value::Bool(true)));
    dispatch(
        ctx,
        callback,
        move || {
            let result = file_operation(&op, file.as_mut(), a, b, position, bytes);
            (op, result)
        },
        move |ctx, (op, result)| {
            let value = result.map_err(|e| {
                if stdin {
                    stdin_error(ctx, e)
                } else {
                    io_error(ctx, &op, "fd", e)
                }
            })?;
            match value {
                Output::Bytes(bytes) => ctx.make_owned_uint8array(bytes),
                Output::Count(n) => Ok(Value::Num(n as f64)),
                Output::Stat(meta) => Ok(stat_value(ctx, &meta, bigint)),
                Output::Done => Ok(Value::Undefined),
            }
        },
    )
}

fn write_bytes(ctx: &mut Ctx, value: Option<&Value>) -> Result<Vec<u8>, Value> {
    value
        .and_then(|v| ctx.typed_array_bytes(v))
        .ok_or_else(|| ctx.make_error("TypeError", "expected bytes"))
}

enum WriteError {
    Open(std::path::PathBuf, io::Error),
    Write(io::Error),
    Close(io::Error),
    ReadOnly,
}

enum Output {
    Bytes(Vec<u8>),
    Stat(std::fs::Metadata),
    Count(usize),
    Done,
}

fn file_operation(
    op: &str,
    file: Option<&mut File>,
    a: f64,
    b: f64,
    position: Option<u64>,
    bytes: Vec<u8>,
) -> io::Result<Output> {
    if op == "readFile" {
        let mut data = Vec::new();
        match file {
            Some(file) => file.read_to_end(&mut data)?,
            None => io::stdin().read_to_end(&mut data)?,
        };
        return Ok(Output::Bytes(data));
    }
    if op == "read" {
        let length = a as usize;
        let Some(file) = file else {
            return read_stdin(length, position.map(|p| p as f64)).map(Output::Bytes);
        };
        let mut data = Vec::new();
        data.try_reserve_exact(length)
            .map_err(|_| io::ErrorKind::InvalidInput)?;
        data.resize(length, 0);
        let n = match position {
            Some(pos) => read_at_position(file, &mut data, pos)?,
            None => file.read(&mut data)?,
        };
        data.truncate(n);
        return Ok(Output::Bytes(data));
    }
    let file = file.ok_or(io::ErrorKind::InvalidInput)?;
    match op {
        "write" => {
            if let Some(pos) = position {
                // Duplicates share their cursor. A seek followed by a write
                // would race another positional operation on the same fd.
                #[cfg(unix)]
                {
                    use std::os::unix::fs::FileExt;
                    file.write_all_at(&bytes, pos)?;
                    return Ok(Output::Count(bytes.len()));
                }
                #[cfg(not(unix))]
                file.seek(SeekFrom::Start(pos))?;
            }
            file.write_all(&bytes)?;
            return Ok(Output::Count(bytes.len()));
        }
        "fstat" => return file.metadata().map(Output::Stat),
        "fsync" => file.sync_all()?,
        "fdatasync" => file.sync_data()?,
        "ftruncate" => file.set_len(if a.is_finite() { a as u64 } else { 0 })?,
        "fchmod" => {
            #[cfg(unix)]
            let perms = {
                use std::os::unix::fs::PermissionsExt;
                std::fs::Permissions::from_mode(a as u32)
            };
            #[cfg(not(unix))]
            let perms = {
                let mut perms = file.metadata()?.permissions();
                perms.set_readonly(a as u32 & 0o200 == 0);
                perms
            };
            file.set_permissions(perms)?;
        }
        #[cfg(unix)]
        "fchown" => std::os::unix::fs::fchown(&*file, Some(a as u32), Some(b as u32))?,
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        "futimes" => {
            use std::os::fd::AsRawFd;
            let times = [timeval_from_secs(a), timeval_from_secs(b)];
            // SAFETY: the worker owns the descriptor and both timevals for this call.
            if unsafe { futimes(file.as_raw_fd(), times.as_ptr()) } != 0 {
                return Err(io::Error::last_os_error());
            }
        }
        _ => return Err(io::ErrorKind::Unsupported.into()),
    }
    Ok(Output::Done)
}
