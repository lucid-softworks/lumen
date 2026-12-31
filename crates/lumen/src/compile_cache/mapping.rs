//! Read a stable cache inode without copying the payload into userspace.
//! MAP_PRIVATE alone does not protect a reader from truncation (SIGBUS) or
//! in-place edits after validation. Reflink into an unnamed file first. The
//! kernel shares data extents and breaks sharing on subsequent writes.
//! Unsupported filesystems take the portable bounded read path.
use std::ffi::{c_int, c_ulong};
use std::fs::{File, OpenOptions};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;
use std::ptr::NonNull;

// O_TMPFILE includes O_DIRECTORY, which differs across Linux ABIs.
const O_DIRECTORY: i32 = if cfg!(target_arch = "aarch64") {
    1 << 14
} else {
    1 << 16
};
const O_TMPFILE: i32 = (1 << 22) | O_DIRECTORY;
const FICLONE: c_ulong = 0x40049409;
const PROT_READ: c_int = 1;
const MAP_PRIVATE: c_int = 2;

unsafe extern "C" {
    fn ioctl(fd: c_int, request: c_ulong, ...) -> c_int;
    fn mmap(
        addr: *mut u8,
        len: usize,
        prot: c_int,
        flags: c_int,
        fd: c_int,
        offset: i64,
    ) -> *mut u8;
    fn munmap(addr: *mut u8, len: usize) -> c_int;
}

// Include change time as well as modification time. A new inode,
// truncation or in-place write forces a new private mapping.
fn identity(m: &std::fs::Metadata) -> (u64, u64, i64, i64, i64, i64) {
    (
        m.dev(),
        m.ino(),
        m.ctime(),
        m.ctime_nsec(),
        m.mtime(),
        m.mtime_nsec(),
    )
}

#[derive(Debug)]
pub(crate) struct Mapping {
    pub(super) file_end: Option<usize>,
    pub(crate) proofs: crate::bytecode::cache::Proofs,
    pub(crate) bodies: crate::snapshot::BodyDirectory,
    identity: (u64, u64, i64, i64, i64, i64),
    ptr: NonNull<u8>,
    len: usize,
}

impl Mapping {
    pub(super) fn unchanged(&self, metadata: &std::fs::Metadata) -> bool {
        self.len as u64 == metadata.len() && self.identity == identity(metadata)
    }

    pub(crate) fn open(
        directory: &Path,
        file: &File,
        metadata: &std::fs::Metadata,
        file_end: Option<usize>,
    ) -> Option<Self> {
        let len = usize::try_from(metadata.len()).ok()?;
        if len == 0 || len > super::MAX_ENTRY {
            return None;
        }
        let private = OpenOptions::new()
            .read(true)
            .write(true)
            .mode(0o600)
            .custom_flags(O_TMPFILE)
            .open(directory)
            .ok()?;
        // SAFETY: FICLONE takes a source descriptor by value. Both files
        // stay open through this call. Check the cloned length independently.
        if unsafe { ioctl(private.as_raw_fd(), FICLONE, file.as_raw_fd()) } != 0
            || private.metadata().ok()?.len() != len as u64
        {
            return None;
        }
        // SAFETY: the clone has no pathname and we never publish or keep
        // a writable handle. The mapping retains the inode after close.
        let ptr = unsafe {
            mmap(
                std::ptr::null_mut(),
                len,
                PROT_READ,
                MAP_PRIVATE,
                private.as_raw_fd(),
                0,
            )
        };
        if ptr == usize::MAX as *mut u8 {
            return None;
        }
        let Some(ptr) = NonNull::new(ptr) else {
            // SAFETY: release a successful but unusable zero-address map.
            unsafe {
                munmap(ptr, len);
            }
            return None;
        };
        Some(Self {
            ptr,
            len,
            file_end,
            identity: identity(metadata),
            proofs: Default::default(),
            bodies: Default::default(),
        })
    }
}

impl std::ops::Deref for Mapping {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        // SAFETY: the read-only region has the checked length and remains
        // mapped for the lifetime of every reference to this owner.
        unsafe { std::slice::from_raw_parts(self.ptr.as_ptr(), self.len) }
    }
}

impl Drop for Mapping {
    fn drop(&mut self) {
        // SAFETY: this is the unique owner of the original mmap range.
        unsafe {
            munmap(self.ptr.as_ptr(), self.len);
        }
    }
}
