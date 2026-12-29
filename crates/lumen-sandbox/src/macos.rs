//! The signed worker enters App Sandbox at exec. Check its entitlement before
//! reading guest data. Darwin does not enforce RLIMIT_AS like Linux.
use std::alloc::{GlobalAlloc, Layout, System};
use std::ffi::{c_char, c_void};
use std::io;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicUsize, Ordering};

struct Budget;
static LIMIT: AtomicUsize = AtomicUsize::new(usize::MAX);
static LIVE: AtomicUsize = AtomicUsize::new(0);

#[global_allocator]
static ALLOCATOR: Budget = Budget;

// SAFETY: Every successful allocation comes from System with the original
// layout. GlobalAlloc's default realloc accounts for both buffers during growth.
unsafe impl GlobalAlloc for Budget {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let limit = LIMIT.load(Ordering::Relaxed);
        if LIVE
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
                n.checked_add(layout.size()).filter(|&size| size <= limit)
            })
            .is_err()
        {
            return null_mut();
        }
        let ptr = unsafe { System.alloc(layout) };
        if ptr.is_null() {
            LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) };
        LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
    }
}

type Ref = *const c_void;

#[link(name = "Security", kind = "framework")]
unsafe extern "C" {
    fn SecTaskCreateFromSelf(allocator: Ref) -> Ref;
    fn SecTaskCopyValueForEntitlement(task: Ref, name: Ref, error: *mut Ref) -> Ref;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFBooleanTrue: Ref;
    fn CFStringCreateWithCString(allocator: Ref, string: *const c_char, encoding: u32) -> Ref;
    fn CFRelease(object: Ref);
}

unsafe extern "C" {
    fn setrlimit(resource: i32, limits: *const [u64; 2]) -> i32;
    fn getdtablesize() -> i32;
    fn close(fd: i32) -> i32;
    fn signal(sig: i32, handler: usize) -> usize;
    fn sigprocmask(how: i32, set: *const u32, old: *mut u32) -> i32;
}

fn sandboxed() -> bool {
    // SAFETY: use the default allocator and a static UTF-8 C string. Release
    // each owned Create/Copy result exactly once, including on lookup failure.
    unsafe {
        let task = SecTaskCreateFromSelf(null());
        let key = CFStringCreateWithCString(
            null(),
            c"com.apple.security.app-sandbox".as_ptr(),
            0x08000100,
        );
        let value = if task.is_null() || key.is_null() {
            null()
        } else {
            SecTaskCopyValueForEntitlement(task, key, null_mut())
        };
        let enabled = value == kCFBooleanTrue;
        for object in [value, key, task] {
            if !object.is_null() {
                CFRelease(object);
            }
        }
        enabled
    }
}

pub fn restrict(cpu: u32, bytes: u64) -> io::Result<()> {
    // SAFETY: single-threaded startup. Only stdio belongs to the worker.
    // Darwin rlimit consists of two u64s and sigset_t is a u32.
    unsafe {
        let max = getdtablesize();
        if max < 3 {
            return Err(io::Error::last_os_error());
        }
        for fd in 3..max {
            close(fd);
        }
        const SIGXCPU: i32 = 24;
        const RLIMIT_NPROC: i32 = 7;
        if signal(SIGXCPU, 0) == usize::MAX
            || sigprocmask(2, &(1 << (SIGXCPU - 1)), null_mut()) != 0
            || setrlimit(0, &[cpu as u64; 2]) != 0 // CPU
            || setrlimit(4, &[0; 2]) != 0 // CORE
            || setrlimit(RLIMIT_NPROC, &[0; 2]) != 0
        {
            return Err(io::Error::last_os_error());
        }
    }
    if cpu == 0 || !sandboxed() || LIVE.load(Ordering::Relaxed) >= bytes as usize {
        return Err(io::Error::other(
            "missing App Sandbox entitlement or invalid budget",
        ));
    }
    LIMIT.store(bytes as usize, Ordering::Relaxed);
    Ok(())
}
