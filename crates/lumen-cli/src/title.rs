//! Linux exposes the main thread name and the original argv bytes separately.
//! Keep this in the CLI so embedding a Runtime never changes its host's argv.
use std::ffi::{c_char, CStr};
use std::sync::atomic::{AtomicPtr, Ordering};
use std::sync::OnceLock;

use lumen_host::{Engine, Value};

static ARGV: AtomicPtr<*mut c_char> = AtomicPtr::new(std::ptr::null_mut());
static SPACE: OnceLock<(usize, usize)> = OnceLock::new();

#[used]
#[link_section = ".init_array"]
static CAPTURE: unsafe extern "C" fn(i32, *mut *mut c_char) = {
    unsafe extern "C" fn capture(argc: i32, argv: *mut *mut c_char) {
        if argc > 0 {
            ARGV.store(argv, Ordering::Relaxed);
        }
    }
    capture
};

/// Called once at the start of main, before starting any threads.
pub fn prepare() {
    let argv = ARGV.swap(std::ptr::null_mut(), Ordering::Relaxed);
    if argv.is_null() {
        return;
    }
    // SAFETY: glibc passes the writable, null-terminated argument vector to
    // ELF initializers. Redirect each slot to a process-lifetime copy before
    // reusing the original contiguous string storage. Stop before environ.
    unsafe {
        let start = *argv;
        let mut end = start;
        let mut slot = argv;
        while !(*slot).is_null() && *slot == end {
            let arg = CStr::from_ptr(*slot);
            end = end.add(arg.to_bytes_with_nul().len());
            *slot = arg.to_owned().into_raw();
            slot = slot.add(1);
        }
        let _ = SPACE.set((start as usize, end as usize - start as usize));
    }
}

pub fn install(engine: &mut Engine) {
    engine.define_global("__setProcessTitle", 1, |_, _, args| {
        if let Some(Value::Str(title)) = args.first() {
            let title = title.as_str().split('\0').next().unwrap_or_default();
            let _ = std::fs::write("/proc/self/comm", title);
            if let Some(&(address, capacity)) = SPACE.get() {
                // SAFETY: prepare reserved this region for the main thread.
                // Leave a terminator and erase any previous longer title.
                let bytes = unsafe { std::slice::from_raw_parts_mut(address as *mut u8, capacity) };
                let n = title.len().min(capacity - 1);
                bytes[..n].copy_from_slice(&title.as_bytes()[..n]);
                bytes[n..].fill(0);
            }
        }
        Ok(Value::Undefined)
    });
    engine
        .eval(
            r#"((update) => {
        delete globalThis.__setProcessTitle;
        let title = process.title;
        Object.defineProperty(process, "title", {
            enumerable: true, configurable: true,
            get() { return title; },
            set(value) { title = String(value); update(title); }
        });
    })(__setProcessTitle)"#,
            false,
        )
        .expect("process title accessor parses");
}
