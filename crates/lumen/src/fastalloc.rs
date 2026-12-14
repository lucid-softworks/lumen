//! A thread-local size-class caching allocator (std-only).
//!
//! The engine's workloads are allocation-bound in exactly the way general-purpose system
//! allocators are slowest: millions of short-lived, same-sized blocks (an `RcBox<RefCell<Object>>`
//! per JS object, an `RcBox<RefCell<Scope>>` per activation, `Props` entry vectors, `LStr`
//! buffers). On macOS in particular, `malloc`/`free` pairs dominate parser-shaped profiles.
//!
//! Cache requests up to 1024 bytes with alignment at most 16. Freed blocks carry
//! their own free-list links, so the cache never allocates metadata recursively.
//! Each size class has one backing layout for both allocation and deallocation.
//! Larger and over-aligned requests go directly to the system allocator.
//!
//! On Linux x64, medium classes subdivide aligned pages into slots. The cache
//! holds whole empty pages and one open batch per class. A block can be freed
//! on another thread, including after its original thread has exited. Teardown
//! returns open slots to their pages and releases cached blocks to the system.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

/// Largest cached block size, in bytes.
const MAX_CLASS: usize = 1024;
/// 16-byte class granularity (also the maximum supported alignment for cached blocks).
const STEP: usize = 16;
const NUM_CLASSES: usize = MAX_CLASS / STEP;
/// A thread can keep at most 16 MiB. Reserve a small list per class so a burst of
/// one size cannot evict all other sizes, and let active classes share the rest.
/// A fixed equal split wastes most of the budget on object-heavy workloads.
const RESERVED_PER_CLASS: usize = 64 * 1024;
const SHARED_BYTES: usize = 16 * 1024 * 1024 - NUM_CLASSES * RESERVED_PER_CLASS;

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
mod pages;

#[inline]
fn cached_size(class: usize) -> usize {
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    if pages::enabled(class) {
        return pages::LAYOUT.align();
    }
    (class + 1) * STEP
}

#[inline]
fn reservation(_class: usize) -> usize {
    // Include the open batch in the same per-thread allowance.
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    if pages::enabled(_class) {
        return RESERVED_PER_CLASS - pages::LAYOUT.align();
    }
    RESERVED_PER_CLASS
}

struct Cache {
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    batches: [Cell<pages::Batch>; NUM_CLASSES],
    heads: [Cell<*mut u8>; NUM_CLASSES],
    bytes: [Cell<usize>; NUM_CLASSES],
    shared: Cell<usize>,
}

impl Cache {
    #[inline]
    fn claim(&self, class: usize) -> bool {
        let size = cached_size(class);
        let bytes = self.bytes[class].get() + size;
        // Charge the entire block that straddles the reserved limit to the pool.
        if bytes > reservation(class) {
            let shared = self.shared.get() + size;
            if shared > SHARED_BYTES {
                return false;
            }
            self.shared.set(shared);
        }
        self.bytes[class].set(bytes);
        true
    }

    #[inline]
    fn release(&self, class: usize) {
        let size = cached_size(class);
        let bytes = self.bytes[class].get();
        if bytes > reservation(class) {
            self.shared.set(self.shared.get() - size);
        }
        self.bytes[class].set(bytes - size);
    }
}

impl Drop for Cache {
    fn drop(&mut self) {
        drain(self);
    }
}

thread_local! {
    static CACHE: Cache = Cache {
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        batches: std::array::from_fn(|_| Cell::default()),
        heads: [const { Cell::new(std::ptr::null_mut()) }; NUM_CLASSES],
        bytes: [const { Cell::new(0) }; NUM_CLASSES],
        shared: Cell::new(0),
    };
}

#[inline]
fn class_of(size: usize, align: usize) -> Option<usize> {
    if align <= STEP && size <= MAX_CLASS && size > 0 {
        Some((size + STEP - 1) / STEP - 1)
    } else {
        None
    }
}

#[inline]
fn class_layout(class: usize) -> Layout {
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    if pages::enabled(class) {
        return pages::LAYOUT;
    }
    // Size is a non-zero multiple of STEP with STEP alignment: always valid.
    unsafe { Layout::from_size_align_unchecked((class + 1) * STEP, STEP) }
}

fn drain(cache: &Cache) {
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    for (class, batch) in cache.batches.iter().enumerate() {
        unsafe { batch.take().flush(class) };
    }
    cache.shared.set(0);
    for (k, head) in cache.heads.iter().enumerate() {
        let layout = class_layout(k);
        let mut p = head.replace(std::ptr::null_mut());
        cache.bytes[k].set(0);
        while !p.is_null() {
            let next = unsafe { *(p as *mut *mut u8) };
            unsafe { System.dealloc(p, layout) };
            p = next;
        }
    }
}

/// Return cached small blocks to the system and ask the platform allocator to release unused
/// pages. Called only after a major GC: doing this on every collection would throw away the hot
/// allocation cache and turn steady-state churn back into malloc/free traffic.
pub(crate) fn trim() {
    let _ = CACHE.try_with(drain);
    #[cfg(target_os = "macos")]
    unsafe {
        unsafe extern "C" {
            fn malloc_zone_pressure_relief(zone: *mut std::ffi::c_void, goal: usize) -> usize;
        }
        // A null zone requests pressure relief from every registered malloc zone (including the
        // nano/tiny zones that may own allocations returned by `System`).
        let _ = malloc_zone_pressure_relief(std::ptr::null_mut(), 0);
    }
}

/// See the module docs.
pub struct ClassAlloc;

impl ClassAlloc {
    /// Terminate the process, letting the OS reclaim this thread's cached free blocks.
    ///
    /// Like [`std::process::exit`], this does not run stack destructors. Executables must
    /// finish their event loop and drop runtime resources before calling it. Ordinary
    /// thread teardown and library users keep the normal cache-draining behavior.
    ///
    /// The cache contains raw storage whose Rust values have already been destroyed.
    /// Discarding its free-list links avoids individually returning those blocks to the
    /// system allocator immediately before the process address space is reclaimed.
    pub fn exit(code: i32) -> ! {
        let _ = CACHE.try_with(|cache| {
            cache.shared.set(0);
            for (head, bytes) in cache.heads.iter().zip(&cache.bytes) {
                head.set(std::ptr::null_mut());
                bytes.set(0);
            }
        });
        std::process::exit(code);
    }
}

#[inline]
unsafe fn take_block(class: usize) -> *mut u8 {
    let cached = CACHE
        .try_with(|c| {
            let p = c.heads[class].get();
            if !p.is_null() {
                c.heads[class].set(unsafe { *(p as *mut *mut u8) });
                c.release(class);
            }
            p
        })
        .unwrap_or(std::ptr::null_mut());
    if !cached.is_null() {
        return cached;
    }
    System.alloc(class_layout(class))
}

#[inline]
unsafe fn put_block(ptr: *mut u8, class: usize) {
    let cached = CACHE
        .try_with(|c| {
            if c.claim(class) {
                unsafe { *(ptr as *mut *mut u8) = c.heads[class].get() };
                c.heads[class].set(ptr);
                true
            } else {
                false
            }
        })
        .unwrap_or(false);
    if !cached {
        System.dealloc(ptr, class_layout(class));
    }
}

unsafe impl GlobalAlloc for ClassAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if let Some(class) = class_of(layout.size(), layout.align()) {
            #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
            if pages::enabled(class) {
                return pages::alloc(class);
            }
            return take_block(class);
        }
        System.alloc(layout)
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if let Some(class) = class_of(layout.size(), layout.align()) {
            #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
            if pages::enabled(class) {
                return pages::dealloc(ptr, class);
            }
            put_block(ptr, class);
            return;
        }
        System.dealloc(ptr, layout)
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // Within one size class a grow/shrink is free; otherwise allocate-copy-free through
        // the same class discipline.
        if let (Some(a), Some(b)) = (
            class_of(layout.size(), layout.align()),
            class_of(new_size, layout.align()),
        ) {
            if a == b {
                return ptr;
            }
        }
        let new_layout = unsafe { Layout::from_size_align_unchecked(new_size, layout.align()) };
        let new_ptr = unsafe { self.alloc(new_layout) };
        if !new_ptr.is_null() {
            unsafe {
                std::ptr::copy_nonoverlapping(ptr, new_ptr, layout.size().min(new_size));
                self.dealloc(ptr, layout);
            }
        }
        new_ptr
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn hot_classes_share_a_bounded_pool_without_starving_small_lists() {
        std::thread::spawn(|| {
            CACHE.with(|cache| {
                // 48-byte blocks do not divide the reserved allowance evenly.
                let hot = 2;
                let size = (hot + 1) * STEP;
                let reserved = RESERVED_PER_CLASS / size;
                for _ in 0..reserved {
                    assert!(cache.claim(hot));
                }
                assert_eq!(cache.shared.get(), 0);
                for _ in 0..SHARED_BYTES / size {
                    assert!(cache.claim(hot));
                }
                assert!(!cache.claim(hot));
                assert_eq!(cache.shared.get(), SHARED_BYTES);
                assert!(cache.claim(0));
                cache.release(hot);
                assert!(cache.claim(hot));
                for _ in 0..SHARED_BYTES / size {
                    cache.release(hot);
                }
                assert_eq!(cache.shared.get(), 0);
                assert_eq!(cache.bytes[hot].get(), reserved * size);
                drain(cache);
                assert!(cache.bytes.iter().all(|bytes| bytes.get() == 0));
            });
        })
        .join()
        .unwrap();
    }

    #[test]
    fn allocations_during_thread_teardown_work_without_a_cache() {
        static DROPPED: AtomicUsize = AtomicUsize::new(0);
        struct AllocatesOnDrop;
        impl Drop for AllocatesOnDrop {
            fn drop(&mut self) {
                for (size, align) in [(33, 8), (192, 16), (512, 8)] {
                    let layout = Layout::from_size_align(size, align).unwrap();
                    unsafe {
                        let p = ClassAlloc.alloc(layout);
                        assert!(!p.is_null());
                        p.write_bytes(0xab, layout.size());
                        ClassAlloc.dealloc(p, layout);
                    }
                }
                DROPPED.fetch_add(1, Ordering::Relaxed);
            }
        }
        thread_local! {
            static LATE: AllocatesOnDrop = const { AllocatesOnDrop };
        }
        std::thread::spawn(|| {
            // Register LATE first, then the allocator cache: reverse destruction order
            // forces LATE's allocation to occur after CACHE has already been destroyed.
            LATE.with(|_| {});
            let layout = Layout::from_size_align(33, 8).unwrap();
            unsafe {
                let p = ClassAlloc.alloc(layout);
                assert!(!p.is_null());
                ClassAlloc.dealloc(p, layout);
            }
        })
        .join()
        .unwrap();
        assert_eq!(DROPPED.load(Ordering::Relaxed), 1);
    }
}
