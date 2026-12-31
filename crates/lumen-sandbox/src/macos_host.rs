use super::Worker;
use std::io;
use std::os::unix::process::CommandExt;
use std::process::Command;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

// rusage_info_v0 from sys/resource.h.
#[repr(C)]
#[derive(Default)]
struct Usage {
    uuid: [u8; 16],
    counters: [u64; 7],
    phys_footprint: u64,
    start: u64,
    exit: u64,
}

unsafe extern "C" {
    fn proc_pid_rusage(pid: i32, flavor: i32, usage: *mut Usage) -> i32;
    fn getdtablesize() -> i32;
    fn fcntl(fd: i32, command: i32, ...) -> i32;
}

pub(super) fn close_on_exec(command: &mut Command) -> io::Result<()> {
    // Closing all descriptors after exec can kill the worker by closing guarded
    // descriptors created by macOS itself. Mark inherited descriptors instead.
    // SAFETY: the child only uses async-signal-safe fcntl and reads errno.
    unsafe {
        let max = getdtablesize();
        if max < 3 {
            return Err(io::Error::last_os_error());
        }
        command.pre_exec(move || {
            for fd in 3..max {
                if fcntl(fd, 2, 1) == -1 {
                    // F_SETFD, FD_CLOEXEC
                    let err = io::Error::last_os_error();
                    if err.raw_os_error() != Some(9) {
                        // EBADF
                        return Err(err);
                    }
                }
            }
            Ok(())
        });
    }
    Ok(())
}

pub(super) fn watch(
    mut worker: Worker,
    stop: Receiver<()>,
    start: Instant,
    wall: Duration,
    bytes: u64,
) -> io::Result<bool> {
    // Already reserved pages can become resident without increasing VM size.
    // Independently charge the whole task's footprint, including compressed memory.
    loop {
        let remaining = wall.saturating_sub(start.elapsed());
        if remaining.is_zero() {
            return Ok(true);
        }
        let mut usage = Usage::default();
        // SAFETY: flavor zero fills exactly one rusage_info_v0. The worker
        // remains our unreaped child until we observe termination.
        if unsafe { proc_pid_rusage(worker.0.id() as i32, 0, &mut usage) } != 0 {
            let err = io::Error::last_os_error();
            if worker.0.try_wait()?.is_some() {
                return Ok(false);
            }
            return Err(err);
        }
        if usage.phys_footprint > bytes {
            return Err(io::Error::other("worker exceeded macOS memory budget"));
        }
        match stop.recv_timeout(remaining.min(Duration::from_millis(2))) {
            Err(RecvTimeoutError::Timeout) => continue,
            _ => return Ok(false),
        }
    }
}
