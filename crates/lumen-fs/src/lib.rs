//! lumen-fs — filesystem ops.
//!
//! JS surface (a `fs` global namespace for now; the `node:fs` module spelling belongs to the
//! future lumen-node compat crate):
//! - Sync path ops: `readFileSync`, `writeFileSync`, `appendFileSync`, `existsSync`,
//!   `unlinkSync`, `mkdirSync` (recursive), `readdirSync`.
//! - Handle ops, backed by the `ResourceTable`: `openSync(path, "r"|"w"|"a"|"r+"|"w+"|"a+")
//!   -> fd`, `readSync(fd)`, `writeSync(fd, data)`, `closeSync(fd)`. Ids are never reused, so a
//!   stale fd is a clean error. Positional/metadata ops back node:fs's fd surface and
//!   FileHandle: `preadSync`/`pwriteSync` (seek + read/write), `fstatSync`, `ftruncateSync`,
//!   `fsyncSync`/`fdatasyncSync`, `fchmodSync`, `futimesSync`.
//! - `fs.promises.readFile/writeFile`: JS glue (`js_init`) wrapping raw callback ops that
//!   spawn the same `std::fs` calls on the threadpool and settle via the `TaskRegistry`.
//!
//! Text-only for now: file contents cross as UTF-8 strings (invalid sequences decode
//! lossily). Binary contents want a `Buffer`/`Uint8Array` bridge in the embed API — deferred,
//! noted. Errors are plain `Error`s carrying the op + path + OS message (no `code`/`errno`
//! fields yet).

use std::cell::RefCell;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};

use lumen_host::{ops, Ctx, Extension, SpawnHandle, TaskRegistry, Value};

mod worker;
pub use worker::{dispatch, op_file_async};

pub fn extension() -> Extension {
    Extension {
        name: "fs",
        globals: &[],
        namespaces: &[
            (
                "fs",
                ops![
                    "readFileSync" (1) => op_read_file_sync,
                    "writeFileSync" (2) => op_write_file_sync,
                    "appendFileSync" (2) => op_append_file_sync,
                    "existsSync" (1) => op_exists_sync,
                    "unlinkSync" (1) => op_unlink_sync,
                    "mkdirSync" (1) => op_mkdir_sync,
                    "readdirSync" (1) => op_readdir_sync,
                    "openSync" (2) => op_open_sync,
                    "readSync" (1) => op_read_fd_sync,
                    "writeSync" (2) => op_write_fd_sync,
                    "closeSync" (1) => op_close_sync,
                    // Positional / fd-based ops backing node:fs's fd surface and FileHandle.
                    "preadSync" (3) => op_pread_sync,
                    "pwriteSync" (3) => op_pwrite_sync,
                    "fstatSync" (2) => op_fstat_sync,
                    "ftruncateSync" (2) => op_ftruncate_sync,
                    "fsyncSync" (1) => op_fsync_sync,
                    "fdatasyncSync" (1) => op_fdatasync_sync,
                    "fchmodSync" (2) => op_fchmod_sync,
                    "fchownSync" (3) => op_fchown_sync,
                    "futimesSync" (3) => op_futimes_sync,
                ],
            ),
            (
                "__fs_async",
                ops![
                    "read" (3) => op_read_async,
                    "write" (4) => op_write_async,
                ],
            ),
            (
                "__fs_native",
                ops![
                    "preadBufferSync" (4) => op_pread_buffer_sync,
                    "readFileSync" (1) => op_read_file_sync,
                    "writeFileSync" (2) => op_write_file_sync,
                    "appendFileSync" (2) => op_append_file_sync,
                    "existsSync" (1) => op_exists_sync,
                    "unlinkSync" (1) => op_unlink_sync,
                    "mkdirSync" (1) => op_mkdir_sync,
                    "readdirSync" (1) => op_readdir_sync,
                    "openSync" (2) => op_open_sync,
                    "readSync" (1) => op_read_fd_sync,
                    "writeSync" (2) => op_write_fd_sync,
                    "closeSync" (1) => op_close_sync,
                    "preadSync" (3) => op_pread_sync,
                    "pwriteSync" (3) => op_pwrite_sync,
                    "fstatSync" (2) => op_fstat_sync,
                    "ftruncateSync" (2) => op_ftruncate_sync,
                    "fsyncSync" (1) => op_fsync_sync,
                    "fdatasyncSync" (1) => op_fdatasync_sync,
                    "fchmodSync" (2) => op_fchmod_sync,
                    "fchownSync" (3) => op_fchown_sync,
                    "futimesSync" (3) => op_futimes_sync,
                ],
            ),
        ],
        state_init: None,
        js_init: Some(JS_PROMISES),
        js_init_snapshot: None,
    }
}

/// `fs.promises` over the raw callback ops. The raw namespace is captured and removed from
/// the global scope — promise construction is exactly the glue JS is better at than Rust.
const JS_PROMISES: &str = r#"
{
    const raw = globalThis.__fs_async;
    delete globalThis.__fs_async;
    fs.promises = {
        readFile: (path) =>
            new Promise((resolve, reject) => raw.read(String(path), resolve, reject)),
        writeFile: (path, data) =>
            new Promise((resolve, reject) => raw.write(String(path), String(data), resolve, reject)),
    };
}
"#;

fn arg_string(ctx: &mut Ctx, args: &[Value], i: usize) -> Result<String, Value> {
    Ok(ctx
        .coerce_string(args.get(i).unwrap_or(&Value::Undefined))?
        .to_string())
}

fn io_error(ctx: &mut Ctx, op: &str, path: &str, e: std::io::Error) -> Value {
    let error = ctx.make_error("Error", format!("{op} '{path}': {e}"));
    if e.kind() == std::io::ErrorKind::NotFound {
        let _ = ctx.set_member(&error, "code", Value::str("ENOENT"));
    } else if e.kind() == std::io::ErrorKind::AlreadyExists {
        let _ = ctx.set_member(&error, "code", Value::str("EEXIST"));
    }
    error
}

// ---- sync path ops ----

fn op_read_file_sync(ctx: &mut Ctx, _this: Value, args: &[Value]) -> Result<Value, Value> {
    let path = arg_string(ctx, args, 0)?;
    match std::fs::read(&path) {
        Ok(bytes) => Ok(Value::from_string(lumen_host::scalar_to_engine_string(
            String::from_utf8_lossy(&bytes).into_owned(),
        ))),
        Err(e) => Err(io_error(ctx, "readFileSync", &path, e)),
    }
}

fn op_write_file_sync(ctx: &mut Ctx, _this: Value, args: &[Value]) -> Result<Value, Value> {
    let path = arg_string(ctx, args, 0)?;
    let data = ctx.coerce_string(args.get(1).unwrap_or(&Value::Undefined))?;
    let data = lumen_host::engine_to_scalar_string(&data);
    std::fs::write(&path, data.as_bytes()).map_err(|e| io_error(ctx, "writeFileSync", &path, e))?;
    Ok(Value::Undefined)
}

fn op_append_file_sync(ctx: &mut Ctx, _this: Value, args: &[Value]) -> Result<Value, Value> {
    let path = arg_string(ctx, args, 0)?;
    let data = ctx.coerce_string(args.get(1).unwrap_or(&Value::Undefined))?;
    let data = lumen_host::engine_to_scalar_string(&data);
    std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(&path)
        .and_then(|mut f| f.write_all(data.as_bytes()))
        .map_err(|e| io_error(ctx, "appendFileSync", &path, e))?;
    Ok(Value::Undefined)
}

fn op_exists_sync(ctx: &mut Ctx, _this: Value, args: &[Value]) -> Result<Value, Value> {
    let path = arg_string(ctx, args, 0)?;
    Ok(Value::Bool(std::path::Path::new(&path).exists()))
}

/// Deletes a file or a link, and never what the link points to.
pub fn remove_file(path: &std::path::Path) -> std::io::Result<()> {
    let result = std::fs::remove_file(path);
    // On Windows a junction or a symbolic link to a directory is itself a directory, which only
    // the call for directories deletes.
    #[cfg(windows)]
    if result.is_err() {
        use std::os::windows::fs::FileTypeExt;
        let metadata = std::fs::symlink_metadata(path);
        if metadata.is_ok_and(|metadata| metadata.file_type().is_symlink_dir()) {
            return std::fs::remove_dir(path);
        }
    }
    result
}

fn op_unlink_sync(ctx: &mut Ctx, _this: Value, args: &[Value]) -> Result<Value, Value> {
    let path = arg_string(ctx, args, 0)?;
    remove_file(path.as_ref()).map_err(|e| io_error(ctx, "unlinkSync", &path, e))?;
    Ok(Value::Undefined)
}

/// Recursive by default (`create_dir_all`) — Node needs `{ recursive: true }`, but the
/// non-recursive failure mode is a trap nobody wants; revisit with an options argument.
fn op_mkdir_sync(ctx: &mut Ctx, _this: Value, args: &[Value]) -> Result<Value, Value> {
    let path = arg_string(ctx, args, 0)?;
    std::fs::create_dir_all(&path).map_err(|e| io_error(ctx, "mkdirSync", &path, e))?;
    Ok(Value::Undefined)
}

fn op_readdir_sync(ctx: &mut Ctx, _this: Value, args: &[Value]) -> Result<Value, Value> {
    let path = arg_string(ctx, args, 0)?;
    let entries = std::fs::read_dir(&path).map_err(|e| io_error(ctx, "readdirSync", &path, e))?;
    let mut names: Vec<String> = entries
        .filter_map(|e| Some(e.ok()?.file_name().to_string_lossy().into_owned()))
        .collect();
    names.sort();
    Ok(ctx.make_array(names.into_iter().map(Value::from_string).collect()))
}

// ---- handle ops (ResourceTable) ----

/// The `ResourceTable` entry for an open file. `RefCell` because reads/writes need `&mut
/// File` while the table hands out shared `Rc`s.
struct FsHandle {
    file: RefCell<File>,
    // OpenOptions requires write access for create_new even when the
    // descriptor requested by the caller is read-only.
    read_only: bool,
}

impl FsHandle {
    fn check_write(&self, ctx: &mut Ctx) -> Result<(), Value> {
        if self.read_only {
            let error = ctx.make_error("Error", "EBADF: descriptor is read-only");
            ctx.member_set(&error, "code", Value::str("EBADF"))?;
            return Err(error);
        }
        Ok(())
    }
}

/// The absolute path of `path` without links, as scripts see it.
///
/// On Windows `std` gives the verbatim form, such as `\\?\C:\dir`. It names the same file, but it
/// is not equal to the path that a script builds itself, and `path.relative` and many programs
/// cannot use it. Node and libuv remove the prefix too.
pub fn canonicalize(path: impl AsRef<std::path::Path>) -> std::io::Result<std::path::PathBuf> {
    let path = std::fs::canonicalize(path)?;
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        if let Some(Component::Prefix(prefix)) = path.components().next() {
            let root = match prefix.kind() {
                Prefix::VerbatimDisk(drive) => format!("{}:", drive as char).into(),
                Prefix::VerbatimUNC(server, share) => {
                    let mut root = std::ffi::OsString::from(r"\\");
                    root.push(server);
                    root.push(r"\");
                    root.push(share);
                    root
                }
                _ => return Ok(path),
            };
            let mut shown = std::path::PathBuf::from(root);
            shown.extend(path.components().skip(1));
            return Ok(shown);
        }
    }
    Ok(path)
}

/// Decode a path argument without replacing non-UTF-8 bytes in Unix buffer views.
pub fn path_arg(ctx: &mut Ctx, args: &[Value], index: usize) -> Result<std::path::PathBuf, Value> {
    #[cfg(unix)]
    if let Some(bytes) = args.get(index).and_then(|v| ctx.typed_array_bytes(v)) {
        use std::os::unix::ffi::OsStringExt;
        return Ok(std::ffi::OsString::from_vec(bytes).into());
    }
    Ok(arg_string(ctx, args, index)?.into())
}

fn op_open_sync(ctx: &mut Ctx, _this: Value, args: &[Value]) -> Result<Value, Value> {
    let path = path_arg(ctx, args, 0)?;
    let (options, read_only) = open_options(ctx, args)?;
    let file = options
        .open(&path)
        .map_err(|e| io_error(ctx, "openSync", &path.to_string_lossy(), e))?;
    Ok(register_file(ctx, file, read_only))
}

fn open_options(ctx: &mut Ctx, args: &[Value]) -> Result<(std::fs::OpenOptions, bool), Value> {
    let mode = match args.get(1) {
        None | Some(Value::Undefined) => "r".to_string(),
        Some(v) => ctx.coerce_string(v)?.to_string(),
    };
    let mut opts = std::fs::OpenOptions::new();
    #[cfg(unix)]
    if let Some(bits) = args.get(2).and_then(Value::as_num_opt) {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(bits as u32);
    }
    match mode.as_str() {
        "rx" => opts.read(true).write(true).create_new(true),
        "wx" | "wx+" | "ax" | "ax+" => opts
            .read(mode.ends_with('+'))
            .write(true)
            .append(mode.starts_with('a'))
            .create_new(true),
        "r" => opts.read(true),
        "w" => opts.write(true).create(true).truncate(true),
        "a" => opts.append(true).create(true),
        // Read+write variants back FileHandle and the fd read/write ops.
        "r+" => opts.read(true).write(true),
        "w+" => opts.read(true).write(true).create(true).truncate(true),
        "a+" => opts.read(true).append(true).create(true),
        other => return Err(ctx.make_error("TypeError", format!("openSync: bad mode '{other}'"))),
    };
    Ok((opts, mode == "rx"))
}

fn register_file(ctx: &mut Ctx, file: File, read_only: bool) -> Value {
    let rid = ctx.resource_table().add(FsHandle {
        file: RefCell::new(file),
        read_only,
    });
    Value::Num(rid as f64)
}

/// Duplicate an open file for child stdio without transferring the parent's handle.
pub fn clone_for_stdio(ctx: &mut Ctx, fd: u32, output: bool) -> Result<File, Value> {
    let handle = fd_handle(ctx, &[Value::Num(fd as f64)])?;
    if output {
        handle.check_write(ctx)?;
    }
    let file = handle.file.borrow();
    file.try_clone()
        .map_err(|e| ctx.make_error("Error", e.to_string()))
}

fn fd_handle(ctx: &mut Ctx, args: &[Value]) -> Result<std::rc::Rc<FsHandle>, Value> {
    let fd = ctx.coerce_number(args.first().unwrap_or(&Value::Undefined))?;
    let handle = (fd.is_finite() && fd >= 0.0)
        .then(|| ctx.resource_table().get::<FsHandle>(fd as u32))
        .flatten();
    handle.ok_or_else(|| ctx.make_error("TypeError", format!("bad file descriptor {fd}")))
}

/// Read everything from the handle's current position (sequential reads consume the file).
fn op_read_fd_sync(ctx: &mut Ctx, _this: Value, args: &[Value]) -> Result<Value, Value> {
    let handle = fd_handle(ctx, args)?;
    let mut bytes = Vec::new();
    handle
        .file
        .borrow_mut()
        .read_to_end(&mut bytes)
        .map_err(|e| io_error(ctx, "readSync", "fd", e))?;
    Ok(Value::from_string(
        String::from_utf8_lossy(&bytes).into_owned(),
    ))
}

fn op_write_fd_sync(ctx: &mut Ctx, _this: Value, args: &[Value]) -> Result<Value, Value> {
    let data = arg_string(ctx, args, 1)?;
    let handle = fd_handle(ctx, args)?;
    handle.check_write(ctx)?;
    handle
        .file
        .borrow_mut()
        .write_all(data.as_bytes())
        .map_err(|e| io_error(ctx, "writeSync", "fd", e))?;
    Ok(Value::Undefined)
}

fn op_close_sync(ctx: &mut Ctx, _this: Value, args: &[Value]) -> Result<Value, Value> {
    let fd = ctx.coerce_number(args.first().unwrap_or(&Value::Undefined))?;
    // Remove the entry before closing, even if the OS reports a write-back failure.
    close_fd_with(ctx, fd, close_file)
}

fn close_fd_with(
    ctx: &mut Ctx,
    fd: f64,
    close: impl FnOnce(File) -> std::io::Result<()>,
) -> Result<Value, Value> {
    close(take_file(ctx, fd)?).map_err(|e| close_error(ctx, e))?;
    Ok(Value::Undefined)
}

fn take_file(ctx: &mut Ctx, fd: f64) -> Result<File, Value> {
    let handle = if (0.0..=f64::from(u32::MAX)).contains(&fd) && fd.fract() == 0.0 {
        ctx.resource_table().get::<FsHandle>(fd as u32)
    } else {
        None
    };
    let Some(handle) = handle else {
        let error = ctx.make_error("Error", "EBADF: bad file descriptor, close");
        ctx.member_set(&error, "code", Value::str("EBADF"))?;
        ctx.member_set(&error, "syscall", Value::str("close"))?;
        return Err(error);
    };
    ctx.resource_table().close(fd as u32);
    let file = std::rc::Rc::try_unwrap(handle)
        .map_err(|_| ctx.make_error("Error", "cannot close a borrowed file"))?
        .file
        .into_inner();
    Ok(file)
}

fn close_error(ctx: &mut Ctx, e: std::io::Error) -> Value {
    // Preserve common close(2)/CloseHandle failures without a new OS crate.
    let code = match e.raw_os_error() {
        #[cfg(unix)]
        Some(9) => "EBADF",
        #[cfg(unix)]
        Some(28) => "ENOSPC",
        #[cfg(target_os = "linux")]
        Some(122) => "EDQUOT",
        #[cfg(target_os = "macos")]
        Some(69) => "EDQUOT",
        #[cfg(windows)]
        Some(6) => "EBADF",
        #[cfg(windows)]
        Some(39 | 112) => "ENOSPC",
        _ if e.kind() == std::io::ErrorKind::Interrupted => "EINTR",
        _ => "EIO",
    };
    let error = io_error(ctx, "close", "fd", e);
    let _ = ctx.member_set(&error, "code", Value::str(code));
    let _ = ctx.member_set(&error, "syscall", Value::str("close"));
    error
}

#[cfg(unix)]
fn close_file(file: File) -> std::io::Result<()> {
    use std::os::fd::IntoRawFd;
    extern "C" {
        fn close(fd: std::ffi::c_int) -> std::ffi::c_int;
    }
    // SAFETY: take ownership from File exactly once. Never retry a possibly released fd.
    if unsafe { close(file.into_raw_fd()) } == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

#[cfg(windows)]
fn close_file(file: File) -> std::io::Result<()> {
    use std::os::windows::io::IntoRawHandle;
    #[link(name = "kernel32")]
    extern "system" {
        fn CloseHandle(handle: *mut std::ffi::c_void) -> i32;
    }
    // SAFETY: this is an owned file handle, not a borrowed or pseudo handle.
    if unsafe { CloseHandle(file.into_raw_handle()) } != 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

#[cfg(not(any(unix, windows)))]
fn close_file(file: File) -> std::io::Result<()> {
    drop(file);
    Ok(())
}

// ---- positional / fd-based ops (back node:fs fd surface + FileHandle) ----

/// `preadSync(fd, length, position)` — read up to `length` bytes. An explicit non-negative
/// position leaves the handle's offset unchanged; otherwise read from and advance that offset.
/// Returns a `Uint8Array` (may be shorter than `length` at EOF).
fn op_pread_sync(ctx: &mut Ctx, _this: Value, args: &[Value]) -> Result<Value, Value> {
    let buf = read_bytes(ctx, args)?;
    ctx.make_uint8array(&buf)
}

fn op_pread_buffer_sync(ctx: &mut Ctx, _this: Value, args: &[Value]) -> Result<Value, Value> {
    let mut buf = read_bytes(ctx, args)?;
    // A short final read shouldn't retain the entire requested capacity.
    buf.shrink_to_fit();
    ctx.make_owned_uint8array_with_proto(buf, args.get(3).unwrap_or(&Value::Undefined))
}

fn read_bytes(ctx: &mut Ctx, args: &[Value]) -> Result<Vec<u8>, Value> {
    let length = ctx.coerce_number(args.get(1).unwrap_or(&Value::Undefined))?;
    let position = args.get(2).and_then(|v| v.as_num_opt());
    let cap = if length.is_finite() && length > 0.0 {
        length as usize
    } else {
        0
    };
    if matches!(args.first(), Some(Value::Num(fd)) if *fd == 0.0) {
        return read_stdin(cap, position).map_err(|e| stdin_error(ctx, e));
    }
    let handle = fd_handle(ctx, args)?;
    let mut file = handle.file.borrow_mut();
    let mut buf = vec![0u8; cap];
    let n = match position.filter(|p| p.is_finite() && *p >= 0.0) {
        Some(pos) => read_at_position(&mut file, &mut buf, pos as u64),
        None => file.read(&mut buf),
    }
    .map_err(|e| io_error(ctx, "read", "fd", e))?;
    buf.truncate(n);
    Ok(buf)
}

fn read_stdin(cap: usize, position: Option<f64>) -> std::io::Result<Vec<u8>> {
    if cap == 0 {
        return Ok(Vec::new());
    }
    let mut buf = vec![0; cap.min(65536)];
    let read = if let Some(pos) = position.filter(|p| p.is_finite() && *p >= 0.0) {
        // A redirected regular file can be seekable. Clone the descriptor
        // so positional reads never take ownership of process stdin.
        #[cfg(unix)]
        {
            use std::os::fd::AsFd;
            std::io::stdin()
                .as_fd()
                .try_clone_to_owned()
                .and_then(|fd| read_at_position(&mut File::from(fd), &mut buf, pos as u64))
        }
        #[cfg(not(unix))]
        {
            let _ = pos;
            Err(std::io::Error::from(std::io::ErrorKind::NotSeekable))
        }
    } else {
        std::io::stdin().read(&mut buf)
    };
    buf.truncate(read?);
    Ok(buf)
}

fn stdin_error(ctx: &mut Ctx, e: std::io::Error) -> Value {
    let code = match e.kind() {
        std::io::ErrorKind::NotSeekable => "ESPIPE",
        std::io::ErrorKind::WouldBlock => "EAGAIN",
        std::io::ErrorKind::Interrupted => "EINTR",
        _ if e.raw_os_error() == Some(9) => "EBADF",
        _ => "EIO",
    };
    let error = ctx.make_error("Error", format!("{code}: {e}, read"));
    let _ = ctx.member_set(&error, "code", Value::str(code));
    let _ = ctx.member_set(&error, "syscall", Value::str("read"));
    error
}

fn read_at_position(file: &mut File, buf: &mut [u8], pos: u64) -> std::io::Result<usize> {
    #[cfg(unix)]
    {
        std::os::unix::fs::FileExt::read_at(file, buf, pos)
    }
    #[cfg(not(unix))]
    {
        // Windows FileExt::seek_read also changes the cursor. Keep the same exclusive
        // borrow while reading and restoring, and attempt restoration even on failure.
        let original = file.stream_position()?;
        let read = file.seek(SeekFrom::Start(pos)).and_then(|_| file.read(buf));
        let restore = file.seek(SeekFrom::Start(original));
        let n = read?;
        restore?;
        Ok(n)
    }
}

/// `pwriteSync(fd, data, position)` — `data` is a string or a `Uint8Array`; seek to `position`
/// first when it is a non-negative number. Returns the number of bytes written.
fn op_pwrite_sync(ctx: &mut Ctx, _this: Value, args: &[Value]) -> Result<Value, Value> {
    let bytes = match args.get(1) {
        Some(v) => match ctx.typed_array_bytes(v) {
            Some(b) => b,
            None => ctx.coerce_string(v)?.as_bytes().to_vec(),
        },
        None => Vec::new(),
    };
    let position = args.get(2).and_then(|v| v.as_num_opt());
    let handle = fd_handle(ctx, args)?;
    handle.check_write(ctx)?;
    let mut file = handle.file.borrow_mut();
    if let Some(pos) = position.filter(|p| p.is_finite() && *p >= 0.0) {
        file.seek(SeekFrom::Start(pos as u64))
            .map_err(|e| io_error(ctx, "write", "fd", e))?;
    }
    file.write_all(&bytes)
        .map_err(|e| io_error(ctx, "write", "fd", e))?;
    Ok(Value::Num(bytes.len() as f64))
}

/// A Node `Stats`-shaped raw object from a handle's metadata (JS `makeStats` adds the methods).
fn stat_value(ctx: &mut Ctx, meta: &std::fs::Metadata, bigint: bool) -> Value {
    let ms = |t: std::io::Result<std::time::SystemTime>| -> f64 {
        t.ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs_f64() * 1000.0)
            .unwrap_or(0.0)
    };
    let ns = |t: std::io::Result<std::time::SystemTime>| -> i128 {
        t.map_or(0, |t| match t.duration_since(std::time::UNIX_EPOCH) {
            Ok(after) => after.as_nanos() as i128,
            Err(before) => -(before.duration().as_nanos() as i128),
        })
    };
    let ft = meta.file_type();
    let kind = if ft.is_file() {
        "file"
    } else if ft.is_dir() {
        "dir"
    } else if ft.is_symlink() {
        "symlink"
    } else {
        "other"
    };
    let o = Value::Obj(ctx.new_object());
    let set = |k: &str, v: i128, ctx: &mut Ctx| {
        let value = if bigint {
            Value::bigint_from_i128(v)
        } else {
            Value::Num(v as f64)
        };
        let _ = ctx.set_member(&o, k, value);
    };
    // Numbers keep the fraction of a millisecond; BigInts carry it in a separate `Ns` field.
    let set_time = |name: &str, ms: f64, ns: i128, ctx: &mut Ctx| {
        if bigint {
            set(&format!("{name}Ms"), ns / 1_000_000, ctx);
            set(&format!("{name}Ns"), ns, ctx);
        } else {
            let _ = ctx.set_member(&o, &format!("{name}Ms"), Value::Num(ms));
        }
    };
    set("size", meta.len() as i128, ctx);
    set_time("mtime", ms(meta.modified()), ns(meta.modified()), ctx);
    set_time("atime", ms(meta.accessed()), ns(meta.accessed()), ctx);
    set_time("birthtime", ms(meta.created()), ns(meta.created()), ctx);
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        set("mode", meta.mode() as i128, ctx);
        set_time(
            "ctime",
            meta.ctime() as f64 * 1000.0 + meta.ctime_nsec() as f64 / 1e6,
            i128::from(meta.ctime()) * 1_000_000_000 + i128::from(meta.ctime_nsec()),
            ctx,
        );
        set("ino", meta.ino() as i128, ctx);
        set("dev", meta.dev() as i128, ctx);
        set("nlink", meta.nlink() as i128, ctx);
        set("uid", meta.uid() as i128, ctx);
        set("gid", meta.gid() as i128, ctx);
        set("rdev", meta.rdev() as i128, ctx);
        set("blksize", meta.blksize() as i128, ctx);
        set("blocks", meta.blocks() as i128, ctx);
    }
    #[cfg(not(unix))]
    {
        let type_bits = if ft.is_dir() { 0o040000 } else { 0o100000 };
        let readonly = meta.permissions().readonly();
        set(
            "mode",
            (type_bits | if readonly { 0o444 } else { 0o666 }) as i128,
            ctx,
        );
        set_time("ctime", ms(meta.modified()), ns(meta.modified()), ctx);
        set("ino", 0, ctx);
        set("dev", 0, ctx);
        set("nlink", 1, ctx);
        set("uid", 0, ctx);
        set("gid", 0, ctx);
        set("rdev", 0, ctx);
        set("blksize", 4096, ctx);
        set("blocks", ((meta.len() + 511) / 512) as i128, ctx);
    }
    let _ = ctx.set_member(&o, "kind", Value::str(kind));
    o
}

/// `fstatSync(fd, bigint)`.
fn op_fstat_sync(ctx: &mut Ctx, _this: Value, args: &[Value]) -> Result<Value, Value> {
    let handle = fd_handle(ctx, args)?;
    let meta = handle
        .file
        .borrow()
        .metadata()
        .map_err(|e| io_error(ctx, "fstat", "fd", e))?;
    let bigint = matches!(args.get(1), Some(Value::Bool(true)));
    Ok(stat_value(ctx, &meta, bigint))
}

/// `ftruncateSync(fd, len)`.
fn op_ftruncate_sync(ctx: &mut Ctx, _this: Value, args: &[Value]) -> Result<Value, Value> {
    let len = ctx.coerce_number(args.get(1).unwrap_or(&Value::Undefined))?;
    let handle = fd_handle(ctx, args)?;
    handle.check_write(ctx)?;
    handle
        .file
        .borrow()
        .set_len(if len.is_finite() && len >= 0.0 {
            len as u64
        } else {
            0
        })
        .map_err(|e| io_error(ctx, "ftruncate", "fd", e))?;
    Ok(Value::Undefined)
}

/// `fsyncSync(fd)`.
fn op_fsync_sync(ctx: &mut Ctx, _this: Value, args: &[Value]) -> Result<Value, Value> {
    let handle = fd_handle(ctx, args)?;
    handle
        .file
        .borrow()
        .sync_all()
        .map_err(|e| io_error(ctx, "fsync", "fd", e))?;
    Ok(Value::Undefined)
}

/// `fdatasyncSync(fd)`.
fn op_fdatasync_sync(ctx: &mut Ctx, _this: Value, args: &[Value]) -> Result<Value, Value> {
    let handle = fd_handle(ctx, args)?;
    handle
        .file
        .borrow()
        .sync_data()
        .map_err(|e| io_error(ctx, "fdatasync", "fd", e))?;
    Ok(Value::Undefined)
}

/// `fchmodSync(fd, mode)`.
fn op_fchmod_sync(ctx: &mut Ctx, _this: Value, args: &[Value]) -> Result<Value, Value> {
    let mode = ctx.coerce_number(args.get(1).unwrap_or(&Value::Undefined))? as u32;
    let handle = fd_handle(ctx, args)?;
    #[cfg(unix)]
    let perms = {
        use std::os::unix::fs::PermissionsExt;
        std::fs::Permissions::from_mode(mode)
    };
    #[cfg(not(unix))]
    let perms = {
        let mut p = handle
            .file
            .borrow()
            .metadata()
            .map_err(|e| io_error(ctx, "fchmod", "fd", e))?
            .permissions();
        p.set_readonly(mode & 0o200 == 0);
        p
    };
    handle
        .file
        .borrow()
        .set_permissions(perms)
        .map_err(|e| io_error(ctx, "fchmod", "fd", e))?;
    Ok(Value::Undefined)
}

fn op_fchown_sync(ctx: &mut Ctx, _this: Value, args: &[Value]) -> Result<Value, Value> {
    let uid = ctx.coerce_number(args.get(1).unwrap_or(&Value::Undefined))? as u32;
    let gid = ctx.coerce_number(args.get(2).unwrap_or(&Value::Undefined))? as u32;
    let handle = fd_handle(ctx, args)?;
    #[cfg(unix)]
    {
        let result = std::os::unix::fs::fchown(&*handle.file.borrow(), Some(uid), Some(gid))
            .map(|()| Value::Undefined)
            .map_err(|error| io_error(ctx, "fchown", "fd", error));
        result
    }
    #[cfg(not(unix))]
    {
        let _ = (uid, gid, handle);
        Err(ctx.make_error("Error", "ENOSYS: fchown is not supported on this platform"))
    }
}

/// `futimesSync(fd, atimeSec, mtimeSec)` — set access/modification times on an open handle.
/// Backed by the BSD `futimes(2)` (present on macOS and glibc Linux); a clean error elsewhere.
fn op_futimes_sync(ctx: &mut Ctx, _this: Value, args: &[Value]) -> Result<Value, Value> {
    let atime = ctx.coerce_number(args.get(1).unwrap_or(&Value::Undefined))?;
    let mtime = ctx.coerce_number(args.get(2).unwrap_or(&Value::Undefined))?;
    let handle = fd_handle(ctx, args)?;
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        use std::os::unix::io::AsRawFd;
        let fd = handle.file.borrow().as_raw_fd();
        let times = [timeval_from_secs(atime), timeval_from_secs(mtime)];
        // SAFETY: `fd` is a live descriptor from the handle; `times` is a valid 2-element array.
        let rc = unsafe { futimes(fd, times.as_ptr()) };
        if rc != 0 {
            return Err(io_error(
                ctx,
                "futime",
                "fd",
                std::io::Error::last_os_error(),
            ));
        }
        Ok(Value::Undefined)
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = (atime, mtime, handle);
        let err = ctx.make_error("Error", "ENOSYS: futimes is not supported on this platform");
        let _ = ctx.set_member(&err, "code", Value::str("ENOSYS"));
        Err(err)
    }
}

#[cfg(target_os = "macos")]
#[repr(C)]
struct Timeval {
    tv_sec: i64,
    tv_usec: i32,
}
#[cfg(target_os = "linux")]
#[repr(C)]
struct Timeval {
    tv_sec: i64,
    tv_usec: i64,
}
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn timeval_from_secs(secs: f64) -> Timeval {
    let s = secs.floor();
    let usec = ((secs - s) * 1_000_000.0).round();
    Timeval {
        tv_sec: s as i64,
        tv_usec: usec as _,
    }
}
#[cfg(any(target_os = "macos", target_os = "linux"))]
extern "C" {
    fn futimes(fd: i32, times: *const Timeval) -> i32;
}

// ---- async ops (threadpool + TaskRegistry; called only by the js_init glue) ----

/// `(path, resolve, reject)`: read off-thread, settle the promise on the loop.
fn op_read_async(ctx: &mut Ctx, _this: Value, args: &[Value]) -> Result<Value, Value> {
    let path = arg_string(ctx, args, 0)?;
    let (resolve, reject) = settle_args(ctx, args, "__fs_async.read")?;
    let id = TaskRegistry::register(ctx, resolve, Some(reject), decode_read, "FSREQPROMISE")?;
    let spawn = spawn_handle(ctx);
    spawn.spawn_blocking(id, move || {
        Box::new(
            std::fs::read(&path)
                .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
                .map_err(|e| format!("readFile '{path}': {e}")),
        )
    });
    Ok(Value::Undefined)
}

/// `(path, data, resolve, reject)`.
fn op_write_async(ctx: &mut Ctx, _this: Value, args: &[Value]) -> Result<Value, Value> {
    let path = arg_string(ctx, args, 0)?;
    let data = ctx.coerce_string(args.get(1).unwrap_or(&Value::Undefined))?;
    let data = lumen_host::engine_to_scalar_string(&data).into_owned();
    let (resolve, reject) = settle_args(ctx, &args[1..], "__fs_async.write")?;
    let id = TaskRegistry::register(ctx, resolve, Some(reject), decode_write, "FSREQPROMISE")?;
    let spawn = spawn_handle(ctx);
    spawn.spawn_blocking(id, move || {
        Box::new(std::fs::write(&path, data).map_err(|e| format!("writeFile '{path}': {e}")))
    });
    Ok(Value::Undefined)
}

/// The trailing `(resolve, reject)` pair the glue passes; anything else is a glue bug.
fn settle_args(ctx: &mut Ctx, args: &[Value], who: &str) -> Result<(Value, Value), Value> {
    match (args.get(1), args.get(2)) {
        (Some(res), Some(rej)) if res.is_callable() && rej.is_callable() => {
            Ok((res.clone(), rej.clone()))
        }
        _ => Err(ctx.make_error("TypeError", format!("{who} expects (resolve, reject)"))),
    }
}

fn spawn_handle(ctx: &mut Ctx) -> SpawnHandle {
    ctx.op_state()
        .get::<SpawnHandle>()
        .expect("runtime installs the spawn handle")
        .clone()
}

fn decode_read(ctx: &mut Ctx, payload: Box<dyn std::any::Any + Send>) -> Result<Vec<Value>, Value> {
    match *payload
        .downcast::<Result<String, String>>()
        .expect("read payload")
    {
        Ok(text) => Ok(vec![Value::from_string(
            lumen_host::scalar_to_engine_string(text),
        )]),
        Err(message) => Err(ctx.make_error("Error", message)),
    }
}

fn decode_write(
    ctx: &mut Ctx,
    payload: Box<dyn std::any::Any + Send>,
) -> Result<Vec<Value>, Value> {
    match *payload
        .downcast::<Result<(), String>>()
        .expect("write payload")
    {
        Ok(()) => Ok(Vec::new()),
        Err(message) => Err(ctx.make_error("Error", message)),
    }
}

#[cfg(test)]
mod close_tests {
    use super::*;

    #[test]
    fn failed_close_reports_eio_and_removes_the_descriptor() {
        let mut engine = lumen_host::Engine::new();
        let ctx = engine.ctx();
        let path = std::env::temp_dir().join(format!("lumen-close-error-{}", std::process::id()));
        let file = File::create(&path).unwrap();
        let rid = ctx.resource_table().add(FsHandle {
            file: RefCell::new(file),
            read_only: false,
        });
        let result = close_fd_with(ctx, rid.into(), |file| {
            drop(file);
            Err(std::io::Error::other("simulated write-back failure"))
        });
        std::fs::remove_file(path).unwrap();
        let error = result.err().expect("the close error must reach JS");
        assert!(!ctx.resource_table().has(rid));
        assert!(matches!(ctx.member_get(&error, "code"), Ok(Value::Str(s)) if &*s == "EIO"));
        assert!(matches!(ctx.member_get(&error, "syscall"), Ok(Value::Str(s)) if &*s == "close"));
    }
}
