//! A page holds one size class. Each free slot belongs either to a
//! thread-local batch or to the shared bitmap, never both. A thread
//! can pass a block to any other thread without transferring its batch.
//! Only the shared bitmap and its partial-page list need the class lock.
use super::{put_block, take_block, Layout, CACHE, NUM_CLASSES, STEP};
use std::{ptr, sync::Mutex};

const PAGE: usize = 8192;
const HEADER: usize = 32;
// Leave room for system allocator boundary tags to avoid nearly a
// full alignment unit of padding between consecutive pages.
const BYTES: usize = PAGE - STEP;
pub(super) const LAYOUT: Layout = unsafe { Layout::from_size_align_unchecked(BYTES, PAGE) };

#[inline]
pub(super) fn enabled(class: usize) -> bool {
    (128..=512).contains(&((class + 1) * STEP))
}

struct Page {
    next: *mut Page,
    prev: *mut Page,
    free: u64,
}
const _: () = assert!(size_of::<Page>() <= HEADER);
const _: () = assert!((BYTES - HEADER) / 128 < 64);

struct List(*mut Page);
// The mutex protects the links and bitmap, which occupy their own
// header separate from every slot handed to an allocator client.
unsafe impl Send for List {}
static LISTS: [Mutex<List>; NUM_CLASSES] =
    [const { Mutex::new(List(ptr::null_mut())) }; NUM_CLASSES];

#[inline]
fn mask(class: usize) -> u64 {
    (1u64 << ((BYTES - HEADER) / ((class + 1) * STEP))) - 1
}

#[derive(Clone, Copy, Default)]
pub(super) struct Batch {
    page: *mut Page,
    free: u64,
}

impl Batch {
    // Reserve every currently available slot. Removing this page from
    // the list lets the caller allocate them without touching the header.
    unsafe fn refill(class: usize) -> Self {
        let mut list = LISTS[class].lock().unwrap_or_else(|e| e.into_inner());
        let page = list.0;
        if page.is_null() {
            drop(list);
            let page = take_block(class).cast::<Page>();
            if page.is_null() {
                return Self::default();
            }
            (*page).free = 0;
            // Expose the backing allocation so a returned interior slot
            // can recover the page address even on another thread.
            let _ = page as usize;
            return Self {
                page,
                free: mask(class),
            };
        }
        list.0 = (*page).next;
        if !list.0.is_null() {
            (*list.0).prev = ptr::null_mut();
        }
        Self {
            page,
            free: std::mem::replace(&mut (*page).free, 0),
        }
    }

    // Transfer all reserved bits together. Only the thread returning
    // the last outstanding slot may recycle the underlying allocation.
    pub(super) unsafe fn flush(self, class: usize) {
        if self.free == 0 {
            return;
        }
        let mut list = LISTS[class].lock().unwrap_or_else(|e| e.into_inner());
        let p = self.page;
        let old = (*p).free;
        let combined = old | self.free;
        if combined == mask(class) {
            if old != 0 {
                let Page { next, prev, .. } = *p;
                if prev.is_null() {
                    list.0 = next;
                } else {
                    (*prev).next = next;
                }
                if !next.is_null() {
                    (*next).prev = prev;
                }
            }
            drop(list);
            put_block(p.cast(), class);
        } else {
            if old == 0 {
                (*p).prev = ptr::null_mut();
                (*p).next = list.0;
                if !list.0.is_null() {
                    (*list.0).prev = p;
                }
                list.0 = p;
            }
            (*p).free = combined;
        }
    }

    #[inline]
    unsafe fn pop(&mut self, class: usize) -> *mut u8 {
        if self.free == 0 {
            *self = Self::refill(class);
            if self.page.is_null() {
                return ptr::null_mut();
            }
        }
        let slot = self.free.trailing_zeros() as usize;
        self.free &= self.free - 1;
        self.page
            .cast::<u8>()
            .add(HEADER + slot * ((class + 1) * STEP))
    }
}

#[inline]
pub(super) unsafe fn alloc(class: usize) -> *mut u8 {
    CACHE
        .try_with(|cache| {
            let cell = &cache.batches[class];
            let mut batch = cell.get();
            let result = batch.pop(class);
            cell.set(batch);
            result
        })
        .unwrap_or_else(|_| {
            // TLS teardown cannot retain a reservation.
            let mut batch = Batch::default();
            let result = batch.pop(class);
            batch.flush(class);
            result
        })
}

#[inline]
pub(super) unsafe fn dealloc(p: *mut u8, class: usize) {
    let addr = p as usize;
    let offset = addr & (PAGE - 1);
    let page = (addr - offset) as *mut Page;
    let slot = (offset - HEADER) / ((class + 1) * STEP);
    let batch = Batch {
        page,
        free: 1 << slot,
    };
    if CACHE
        .try_with(|cache| {
            let cell = &cache.batches[class];
            let old = cell.get();
            if old.page == page {
                cell.set(Batch {
                    page,
                    free: old.free | batch.free,
                });
            } else {
                cell.set(batch);
                old.flush(class);
            }
        })
        .is_err()
    {
        batch.flush(class);
    }
}

#[cfg(test)]
mod tests {
    use super::super::{trim, ClassAlloc, CACHE};
    use std::{
        alloc::{GlobalAlloc, Layout},
        thread,
    };

    #[test]
    fn partial_pages_survive_thread_exit_remote_frees_and_trim() {
        // Interleave each page across workers. The allocating thread exits
        // before consumers verify the payloads and return their slots.
        let groups = thread::spawn(|| {
            let mut groups: [Vec<_>; 4] = Default::default();
            for size in (128..=512).step_by(16) {
                let layout = Layout::from_size_align(size, 16).unwrap();
                for j in 0..153 {
                    let p = unsafe { ClassAlloc.alloc(layout) };
                    assert!(!p.is_null());
                    assert_eq!(p as usize % 16, 0);
                    unsafe { p.write_bytes(j as u8, size) };
                    groups[j % 4].push((p as usize, layout, j as u8));
                }
            }
            groups
        })
        .join()
        .unwrap();
        thread::scope(|scope| {
            for group in groups {
                scope.spawn(move || {
                    for (addr, layout, byte) in group {
                        unsafe {
                            let p = addr as *mut u8;
                            assert!(std::slice::from_raw_parts(p, layout.size())
                                .iter()
                                .all(|b| *b == byte));
                            ClassAlloc.dealloc(p, layout);
                            if byte % 7 == 0 {
                                trim();
                            }
                            let q = ClassAlloc.alloc(layout);
                            assert!(!q.is_null());
                            q.write_bytes(0x99, layout.size());
                            ClassAlloc.dealloc(q, layout);
                        }
                    }
                });
            }
        });
    }

    #[test]
    fn realloc_preserves_contents_across_page_and_system_boundaries() {
        thread::spawn(|| unsafe {
            let mut layout = Layout::from_size_align(111, 8).unwrap();
            let mut p = ClassAlloc.alloc(layout);
            assert!(!p.is_null());
            for n in [113, 128, 192, 193, 512, 513, 2048, 256, 64] {
                p.write_bytes(0xab, layout.size());
                p = ClassAlloc.realloc(p, layout, n);
                assert!(!p.is_null());
                trim();
                assert!(std::slice::from_raw_parts(p, layout.size().min(n))
                    .iter()
                    .all(|b| *b == 0xab));
                layout = Layout::from_size_align(n, 8).unwrap();
            }
            ClassAlloc.dealloc(p, layout);
            trim();
            CACHE.with(|c| assert!(c.batches.iter().all(|b| b.get().free == 0)));
        })
        .join()
        .unwrap();
    }
}
