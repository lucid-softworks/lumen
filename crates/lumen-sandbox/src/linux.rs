//! Linux x86-64 and AArch64 syscall ABIs. Fail closed before accepting any guest bytes.
use std::io;

#[repr(C)]
struct Limit {
    soft: u64,
    hard: u64,
}

#[repr(C)]
struct Filter {
    code: u16,
    yes: u8,
    no: u8,
    value: u32,
}

#[repr(C)]
struct Program {
    len: u16,
    filter: *const Filter,
}

unsafe extern "C" {
    fn getpagesize() -> i32;
    fn setrlimit(resource: i32, limit: *const Limit) -> i32;
    fn prctl(option: i32, ...) -> i32;
    fn syscall(number: i64, ...) -> i64;
}

fn check(result: i64) -> io::Result<()> {
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

fn limit(resource: i32, value: u64) -> io::Result<()> {
    let limit = Limit {
        soft: value,
        hard: value,
    };
    // SAFETY: Linux copies the two rlim_t fields during this call.
    check(unsafe { setrlimit(resource, &limit) }.into())
}

pub fn restrict(cpu: u32, bytes: u64) -> io::Result<()> {
    // RLIMIT_AS only prevents growth. Reject a worker that already exceeds the cap.
    let pages = std::fs::read_to_string("/proc/self/statm")?
        .split_whitespace()
        .next()
        .and_then(|s| s.parse::<u64>().ok())
        .ok_or_else(|| io::Error::other("missing worker size"))?;
    // SAFETY: getpagesize has no arguments and returns the kernel page size.
    let page_size = unsafe { getpagesize() };
    if cpu == 0 || page_size <= 0 || pages > bytes / page_size as u64 {
        return Err(io::Error::other("insufficient worker budget"));
    }
    limit(0, cpu.into())?; // RLIMIT_CPU
    limit(4, 0)?; // RLIMIT_CORE
    limit(9, bytes)?; // RLIMIT_AS

    // Classic BPF over struct seccomp_data. Check the ABI first. Exact syscall
    // matches also reject the x32 syscall bit. Unmatched calls kill the worker.
    let load = |value| Filter {
        code: 0x20,
        yes: 0,
        no: 0,
        value,
    };
    let equal = |value, yes, no| Filter {
        code: 0x15,
        yes,
        no,
        value,
    };
    let ret = |value| Filter {
        code: 0x06,
        yes: 0,
        no: 0,
        value,
    };
    const KILL: u32 = 0x8000_0000;
    const ALLOW: u32 = 0x7fff_0000;
    // Audit architecture and syscall numbers from the Linux UAPI headers.
    // Keep both lists in the same order so the policies stay identical.
    #[cfg(target_arch = "x86_64")]
    let (arch, mmap, mprotect, allowed) = (
        0xc000_003e,
        9,
        10,
        [
            0, 1, // read, write
            11, 12, 25, 28, // munmap, brk, mremap, madvise
            60, 231, // exit, exit_group
            35, 230, // nanosleep, clock_nanosleep (timed Atomics.waitAsync)
            14, 202, 228, 318, // rt_sigprocmask, futex, clock_gettime, getrandom
        ],
    );
    #[cfg(target_arch = "aarch64")]
    let (arch, mmap, mprotect, allowed) = (
        0xc000_00b7,
        222,
        226,
        [
            63, 64, // read, write
            215, 214, 216, 233, // munmap, brk, mremap, madvise
            93, 94, // exit, exit_group
            101, 115, // nanosleep, clock_nanosleep
            135, 98, 113, 278, // rt_sigprocmask, futex, clock_gettime, getrandom
        ],
    );
    let mut filter = vec![load(4), equal(arch, 1, 0), ret(KILL), load(0)];
    // Only stdin/stdout pipes remain. No opening files, sockets or spawning processes.
    for nr in allowed {
        filter.extend([equal(nr, 0, 1), ret(ALLOW)]);
    }
    // mmap and mprotect both take prot as argument 2. Disallow PROT_EXEC.
    filter.extend([
        equal(mmap, 2, 0),
        equal(mprotect, 1, 0),
        ret(KILL),
        load(16 + 2 * 8),
        Filter {
            code: 0x45,
            yes: 0,
            no: 1,
            value: 4,
        }, // JSET
        ret(KILL),
        ret(ALLOW),
    ]);
    let program = Program {
        len: filter.len() as u16,
        filter: filter.as_ptr(),
    };
    // SAFETY: single-threaded worker, no other descriptor owners. close_range
    // takes scalar arguments. prctl copies the live program and filter synchronously.
    unsafe {
        check(syscall(436, 2u32, u32::MAX, 0u32))?;
        check(prctl(4, 0usize, 0usize, 0usize, 0usize).into())?; // SET_DUMPABLE
        check(prctl(38, 1usize, 0usize, 0usize, 0usize).into())?; // NO_NEW_PRIVS
        check(prctl(22, 2usize, &program, 0usize, 0usize).into()) // SECCOMP_MODE_FILTER
    }
}
