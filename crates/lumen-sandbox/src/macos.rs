//! The signed worker enters App Sandbox at exec. Check its entitlement before
//! reading guest data. Charge startup footprint and bound all further mappings.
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

// A medium libmalloc allocation can require a new region as large as the
// entire VM budget. Map these buffers individually so the kernel charges
// only their page-rounded size. Both supported Macs have pages >= 4 KiB.
fn direct_mapping(layout: Layout) -> bool {
    layout.size() >= 15 * 1024 && layout.align() <= 4096
}

// SAFETY: The layout alone selects the matching allocator and deallocator.
// GlobalAlloc's default realloc accounts for both buffers during growth.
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
        let ptr = if direct_mapping(layout) {
            const READ_WRITE: i32 = 3;
            const PRIVATE_ANON: i32 = 0x1002;
            // SAFETY: The kernel chooses a page-aligned address for a private
            // writable mapping. MAP_FAILED is not a usable allocation.
            let addr = unsafe { mmap(null_mut(), layout.size(), READ_WRITE, PRIVATE_ANON, -1, 0) };
            if addr as isize == -1 {
                null_mut()
            } else {
                addr.cast()
            }
        } else {
            unsafe { System.alloc(layout) }
        };
        if ptr.is_null() {
            LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if direct_mapping(layout) {
            // SAFETY: GlobalAlloc requires the original pointer and layout.
            unsafe { munmap(ptr.cast(), layout.size()) };
        } else {
            unsafe { System.dealloc(ptr, layout) };
        }
        LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
    }
}

type Ref = *const c_void;

#[link(name = "Security", kind = "framework")]
unsafe extern "C" {
    fn mmap(
        addr: *mut c_void,
        len: usize,
        prot: i32,
        flags: i32,
        fd: i32,
        offset: i64,
    ) -> *mut c_void;
    fn munmap(addr: *mut c_void, len: usize) -> i32;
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
    static mach_task_self_: u32;
    fn task_info(task: u32, flavor: u32, info: *mut u32, count: *mut u32) -> i32;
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

// TASK_VM_INFO revision 1, through phys_footprint (mach/task_info.h).
#[repr(C)]
#[derive(Default)]
struct VmInfo {
    virtual_size: u64,
    regions: i32,
    page_size: i32,
    counters: [u64; 16],
    phys_footprint: u64,
}

fn limit_address_space(bytes: u64) -> io::Result<()> {
    const TASK_VM_INFO: u32 = 22;
    const COUNT: u32 = (size_of::<VmInfo>() / size_of::<u32>()) as u32;
    const RLIMIT_AS: i32 = 5;
    let mut info = VmInfo::default();
    let mut count = COUNT;
    // SAFETY: task_info counts 32-bit words. The self port is borrowed.
    let status = unsafe {
        task_info(
            mach_task_self_,
            TASK_VM_INFO,
            (&raw mut info).cast(),
            &mut count,
        )
    };
    if status != 0 || count != COUNT || info.phys_footprint == 0 || info.phys_footprint >= bytes {
        return Err(io::Error::other(
            "cannot fit worker startup in memory budget",
        ));
    }
    // dyld reserves a large virtual range even for a tiny process. Charge the
    // physical startup footprint and allow only the remainder as VM growth.
    let ceiling = info
        .virtual_size
        .checked_add(bytes - info.phys_footprint)
        .ok_or_else(|| io::Error::other("worker address space limit overflow"))?;
    // SAFETY: Darwin rlimit has two u64 fields. Lower both before reading JS.
    if unsafe { setrlimit(RLIMIT_AS, &[ceiling; 2]) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

pub fn restrict<T>(
    cpu: u32,
    bytes: u64,
    initialize: impl FnOnce() -> io::Result<T>,
) -> io::Result<T> {
    // SAFETY: Darwin rlimit consists of two u64s and sigset_t is a u32.
    unsafe {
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
    // Let libmalloc reserve its zones for the trusted runtime before measuring
    // VM growth. Charge the initialized task's footprint to the same budget.
    let runtime = initialize()?;
    limit_address_space(bytes)?;
    Ok(runtime)
}
