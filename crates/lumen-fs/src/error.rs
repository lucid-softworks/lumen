//! The errors of file operations as Node reports them: libuv's name, number and message, with
//! the system call and the paths.
use std::borrow::Cow;
use std::io::{Error, ErrorKind};

use lumen_host::{Ctx, Value};

/// Each name with its errno on Linux and on macOS, and with libuv's own number on Windows.
const ERRORS: &[(&str, i32, i32, i32, &str)] = &[
    ("EACCES", 13, 13, 4092, "permission denied"),
    ("EAGAIN", 11, 35, 4088, "resource temporarily unavailable"),
    ("EBADF", 9, 9, 4083, "bad file descriptor"),
    ("EBUSY", 16, 16, 4082, "resource busy or locked"),
    ("EEXIST", 17, 17, 4075, "file already exists"),
    (
        "EFAULT",
        14,
        14,
        4074,
        "bad address in system call argument",
    ),
    ("EFBIG", 27, 27, 4036, "file too large"),
    ("EINTR", 4, 4, 4072, "interrupted system call"),
    ("EINVAL", 22, 22, 4071, "invalid argument"),
    ("EIO", 5, 5, 4070, "i/o error"),
    ("EISDIR", 21, 21, 4068, "illegal operation on a directory"),
    ("ELOOP", 40, 62, 4067, "too many symbolic links encountered"),
    ("EMFILE", 24, 24, 4066, "too many open files"),
    ("EMLINK", 31, 31, 4032, "too many links"),
    ("ENAMETOOLONG", 36, 63, 4064, "name too long"),
    ("ENFILE", 23, 23, 4061, "file table overflow"),
    ("ENODEV", 19, 19, 4059, "no such device"),
    ("ENOENT", 2, 2, 4058, "no such file or directory"),
    ("ENOMEM", 12, 12, 4057, "not enough memory"),
    ("ENOSPC", 28, 28, 4055, "no space left on device"),
    ("ENOSYS", 38, 78, 4054, "function not implemented"),
    ("ENOTDIR", 20, 20, 4052, "not a directory"),
    ("ENOTEMPTY", 39, 66, 4051, "directory not empty"),
    ("ENOTSUP", 95, 45, 4049, "operation not supported on socket"),
    ("ENOTTY", 25, 25, 4029, "inappropriate ioctl for device"),
    ("ENXIO", 6, 6, 4033, "no such device or address"),
    (
        "EOVERFLOW",
        75,
        84,
        4026,
        "value too large for defined data type",
    ),
    ("EPERM", 1, 1, 4048, "operation not permitted"),
    ("EPIPE", 32, 32, 4047, "broken pipe"),
    ("EROFS", 30, 30, 4043, "read-only file system"),
    ("ESPIPE", 29, 29, 4041, "invalid seek"),
    ("ETIMEDOUT", 110, 60, 4039, "connection timed out"),
    ("ETXTBSY", 26, 26, 4038, "text file is busy"),
    ("EXDEV", 18, 18, 4037, "cross-device link not permitted"),
];

struct Description {
    code: &'static str,
    /// Negative, as in `error.errno`.
    errno: i32,
    message: Cow<'static, str>,
}

fn host_number(&(_, linux, apple, windows, _): &(&str, i32, i32, i32, &str)) -> i32 {
    if cfg!(windows) {
        windows
    } else if cfg!(target_vendor = "apple") {
        apple
    } else {
        linux
    }
}

fn named(code: &str) -> Description {
    let row = ERRORS
        .iter()
        .find(|row| row.0 == code)
        .expect("the table has every code used here");
    Description {
        code: row.0,
        errno: -host_number(row),
        message: row.4.into(),
    }
}

/// An error of the standard library that has no number of the system.
fn code_of_kind(kind: ErrorKind) -> Option<&'static str> {
    Some(match kind {
        ErrorKind::AlreadyExists => "EEXIST",
        ErrorKind::BrokenPipe => "EPIPE",
        ErrorKind::CrossesDevices => "EXDEV",
        ErrorKind::DirectoryNotEmpty => "ENOTEMPTY",
        ErrorKind::Interrupted => "EINTR",
        ErrorKind::InvalidInput => "EINVAL",
        ErrorKind::IsADirectory => "EISDIR",
        ErrorKind::NotADirectory => "ENOTDIR",
        ErrorKind::NotFound => "ENOENT",
        ErrorKind::NotSeekable => "ESPIPE",
        ErrorKind::PermissionDenied => "EACCES",
        ErrorKind::ReadOnlyFilesystem => "EROFS",
        ErrorKind::StorageFull => "ENOSPC",
        ErrorKind::Unsupported => "ENOTSUP",
        ErrorKind::WouldBlock => "EAGAIN",
        _ => return None,
    })
}

#[cfg(not(windows))]
fn describe(e: &Error, _syscall: &str, _path: Option<&str>) -> Description {
    let other = |errno| Description {
        code: "EIO",
        errno,
        message: e.to_string().into(),
    };
    let Some(number) = e.raw_os_error() else {
        return code_of_kind(e.kind()).map_or_else(|| other(named("EIO").errno), named);
    };
    match ERRORS.iter().find(|row| host_number(row) == number) {
        Some(row) => named(row.0),
        // libuv has no name for the quota. Programs look for this one.
        None if e.kind() == ErrorKind::QuotaExceeded => Description {
            code: "EDQUOT",
            errno: -number,
            message: "disk quota exceeded".into(),
        },
        None => other(-number),
    }
}

/// Windows errors follow `uv_translate_sys_error`, and the calls where libuv knows better.
#[cfg(windows)]
fn describe(e: &Error, syscall: &str, path: Option<&str>) -> Description {
    const ERROR_ACCESS_DENIED: i32 = 5;
    let is_dir = || path.is_some_and(|path| std::path::Path::new(path).is_dir());
    let code = match (e.raw_os_error(), syscall) {
        (None, _) => code_of_kind(e.kind()),
        // The handle was not opened for this.
        (Some(ERROR_ACCESS_DENIED), "read" | "write") if path.is_none() => Some("EBADF"),
        (Some(ERROR_ACCESS_DENIED), "open") if is_dir() => Some("EISDIR"),
        // ERROR_INVALID_NAME and ERROR_DIRECTORY
        (Some(123 | 267), "mkdir") => Some("EINVAL"),
        (Some(267), "scandir") => Some("ENOTDIR"),
        (Some(number), _) => windows_code(number),
    };
    code.map_or_else(
        || {
            let (code, errno) = match e.raw_os_error() {
                Some(_) => ("UNKNOWN", -4094),
                None => ("EIO", named("EIO").errno),
            };
            Description {
                code,
                errno,
                message: e.to_string().into(),
            }
        },
        named,
    )
}

#[cfg(windows)]
fn windows_code(number: i32) -> Option<&'static str> {
    Some(match number {
        // NOACCESS, ELEVATION_REQUIRED, CANT_ACCESS_FILE
        998 | 740 | 1920 => "EACCES",
        // INVALID_HANDLE, INVALID_FLAGS
        6 | 1004 => "EBADF",
        // SHARING_VIOLATION, LOCK_VIOLATION, PIPE_BUSY
        32 | 33 | 231 => "EBUSY",
        // FILE_EXISTS, ALREADY_EXISTS
        80 | 183 => "EEXIST",
        // INVALID_DATA, INVALID_PARAMETER, INSUFFICIENT_BUFFER, SYMLINK_NOT_SUPPORTED,
        // NOT_A_REPARSE_POINT
        13 | 87 | 122 | 1464 | 4390 => "EINVAL",
        // CRC, SECTOR_NOT_FOUND, GEN_FAILURE, OPEN_FAILED, IO_DEVICE
        23 | 27 | 31 | 110 | 1117 => "EIO",
        // INVALID_FUNCTION
        1 => "EISDIR",
        // CANT_RESOLVE_FILENAME
        1921 => "ELOOP",
        // TOO_MANY_OPEN_FILES
        4 => "EMFILE",
        // FILENAME_EXCED_RANGE
        206 => "ENAMETOOLONG",
        // FILE_NOT_FOUND, PATH_NOT_FOUND, INVALID_DRIVE, INVALID_NAME, BAD_PATHNAME, DIRECTORY,
        // INVALID_REPARSE_DATA
        2 | 3 | 15 | 123 | 161 | 267 | 4392 => "ENOENT",
        // NOT_ENOUGH_MEMORY, OUTOFMEMORY
        8 | 14 => "ENOMEM",
        // HANDLE_DISK_FULL, CANNOT_MAKE, DISK_FULL
        39 | 82 | 112 => "ENOSPC",
        // DIR_NOT_EMPTY
        145 => "ENOTEMPTY",
        // NOT_SUPPORTED
        50 => "ENOTSUP",
        // ACCESS_DENIED, PRIVILEGE_NOT_HELD
        5 | 1314 => "EPERM",
        // BROKEN_PIPE, BAD_PIPE, NO_DATA, PIPE_NOT_CONNECTED
        109 | 230 | 232 | 233 => "EPIPE",
        // WRITE_PROTECT
        19 => "EROFS",
        // SEM_TIMEOUT
        121 => "ETIMEDOUT",
        // NOT_SAME_DEVICE
        17 => "EXDEV",
        _ => return None,
    })
}

/// Node resolves a path for Windows before the call, so its errors show the full one.
fn shown_path(path: &str) -> Cow<'_, str> {
    #[cfg(windows)]
    if let Ok(full) = std::path::absolute(path) {
        let full = full.to_string_lossy();
        return match full.strip_prefix(r"\\?\UNC\") {
            Some(share) => format!(r"\\{share}"),
            None => full.strip_prefix(r"\\?\").unwrap_or(&full).to_owned(),
        }
        .into();
    }
    path.into()
}

/// `path` is `None` for an operation on a descriptor.
pub fn file_error(
    ctx: &mut Ctx,
    syscall: &str,
    path: Option<&str>,
    dest: Option<&str>,
    e: &Error,
) -> Value {
    let Description {
        code,
        errno,
        message,
    } = describe(e, syscall, path);
    // These two show what the caller passed: a link target and a name template.
    let path = path.map(|path| match syscall {
        "symlink" | "mkdtemp" => path.into(),
        _ => shown_path(path),
    });
    let dest = dest.map(shown_path);
    let mut text = format!("{code}: {message}, {syscall}");
    if let Some(path) = &path {
        text.push_str(&format!(" '{path}'"));
    }
    if let Some(dest) = &dest {
        text.push_str(&format!(" -> '{dest}'"));
    }
    let error = ctx.make_error("Error", text);
    let fields = [
        ("errno", Some(Value::Num(errno.into()))),
        ("code", Some(Value::str(code))),
        ("syscall", Some(Value::str(syscall))),
        ("path", path.as_deref().map(Value::str)),
        ("dest", dest.as_deref().map(Value::str)),
    ];
    for (name, value) in fields {
        if let Some(value) = value {
            let _ = ctx.set_member(&error, name, value);
        }
    }
    error
}

/// An operation on a descriptor that is not open, or not open for it.
pub fn bad_descriptor(ctx: &mut Ctx, syscall: &str) -> Value {
    #[cfg(windows)]
    const ERROR_BAD_DESCRIPTOR: i32 = 6;
    #[cfg(not(windows))]
    const ERROR_BAD_DESCRIPTOR: i32 = 9;
    let e = Error::from_raw_os_error(ERROR_BAD_DESCRIPTOR);
    file_error(ctx, syscall, None, None, &e)
}
