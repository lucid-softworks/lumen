//! Access and modification times for `utimes`, `lutimes` and `futimes`, in seconds since the Unix
//! epoch. Linux and macOS use the BSD calls, Windows uses `std`.

use std::fs::File;
use std::io;

/// Splits a time into whole seconds and the rest, which counts in units of `1 / per_second`.
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
fn split(seconds: f64, per_second: i64) -> (i64, i64) {
    let units = (seconds * per_second as f64).round() as i64;
    (units.div_euclid(per_second), units.rem_euclid(per_second))
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
mod bsd {
    use std::os::raw::c_char;

    #[repr(C)]
    pub struct Timeval {
        tv_sec: i64,
        #[cfg(target_os = "macos")]
        tv_usec: i32,
        #[cfg(target_os = "linux")]
        tv_usec: i64,
    }

    impl Timeval {
        pub fn from_secs(seconds: f64) -> Self {
            let (seconds, micros) = super::split(seconds, 1_000_000);
            Self {
                tv_sec: seconds,
                tv_usec: micros as _,
            }
        }
    }

    extern "C" {
        pub fn futimes(fd: i32, times: *const Timeval) -> i32;
        pub fn utimes(path: *const c_char, times: *const Timeval) -> i32;
        pub fn lutimes(path: *const c_char, times: *const Timeval) -> i32;
    }
}

/// Sets the times of an open file.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub fn set_file_times(file: &File, atime: f64, mtime: f64) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    let times = [
        bsd::Timeval::from_secs(atime),
        bsd::Timeval::from_secs(mtime),
    ];
    // SAFETY: `file` keeps the descriptor open; `times` is a valid 2-element array.
    match unsafe { bsd::futimes(file.as_raw_fd(), times.as_ptr()) } {
        0 => Ok(()),
        _ => Err(io::Error::last_os_error()),
    }
}

/// Sets the times of a path. Without `follow`, a link gets them instead of its target.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub fn set_path_times(path: &str, atime: f64, mtime: f64, follow: bool) -> io::Result<()> {
    let path = std::ffi::CString::new(path)?;
    let times = [
        bsd::Timeval::from_secs(atime),
        bsd::Timeval::from_secs(mtime),
    ];
    // SAFETY: `path` is NUL-terminated; `times` is a valid 2-element array.
    let result = unsafe {
        if follow {
            bsd::utimes(path.as_ptr(), times.as_ptr())
        } else {
            bsd::lutimes(path.as_ptr(), times.as_ptr())
        }
    };
    match result {
        0 => Ok(()),
        _ => Err(io::Error::last_os_error()),
    }
}

/// Sets the times of an open file.
#[cfg(windows)]
pub fn set_file_times(file: &File, atime: f64, mtime: f64) -> io::Result<()> {
    file.set_times(
        std::fs::FileTimes::new()
            .set_accessed(system_time(atime)?)
            .set_modified(system_time(mtime)?),
    )
}

/// Sets the times of a path. Without `follow`, a link gets them instead of its target.
#[cfg(windows)]
pub fn set_path_times(path: &str, atime: f64, mtime: f64, follow: bool) -> io::Result<()> {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_WRITE_ATTRIBUTES: u32 = 0x100;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    // Without this flag, directories cannot be opened.
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    let link = if follow {
        0
    } else {
        FILE_FLAG_OPEN_REPARSE_POINT
    };
    // This access is enough for the times and is granted for read-only files too.
    let file = std::fs::OpenOptions::new()
        .access_mode(FILE_WRITE_ATTRIBUTES)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | link)
        .open(path)?;
    set_file_times(&file, atime, mtime)
}

/// Windows counts from 1601 in steps of 100 ns. Times outside its range are an error.
#[cfg(windows)]
fn system_time(seconds: f64) -> io::Result<std::time::SystemTime> {
    use std::time::{Duration, UNIX_EPOCH};
    let (seconds, steps) = split(seconds, 10_000_000);
    let whole = Duration::from_secs(seconds.unsigned_abs());
    if seconds < 0 {
        UNIX_EPOCH.checked_sub(whole)
    } else {
        UNIX_EPOCH.checked_add(whole)
    }
    .and_then(|time| time.checked_add(Duration::from_nanos(steps as u64 * 100)))
    .ok_or_else(|| io::ErrorKind::InvalidInput.into())
}

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
pub fn set_file_times(_file: &File, _atime: f64, _mtime: f64) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
pub fn set_path_times(_path: &str, _atime: f64, _mtime: f64, _follow: bool) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(all(test, any(target_os = "macos", target_os = "linux", windows)))]
mod tests {
    use super::split;

    #[test]
    fn the_rest_is_never_negative_or_a_whole_second() {
        assert_eq!(
            split(1_700_000_000.123, 1_000_000),
            (1_700_000_000, 123_000)
        );
        assert_eq!(split(1.999_999_9, 1_000_000), (2, 0));
        assert_eq!(split(-1.5, 10_000_000), (-2, 5_000_000));
        assert_eq!(split(-0.000_000_01, 1_000_000), (0, 0));
    }
}
