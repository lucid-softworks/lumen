//! Linux x86-64 fast paths. Fall back to portable I/O on other platforms.
use super::Result;
use std::{
    ffi::{c_char, c_int, c_void, CString},
    fs::File,
    io,
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::ffi::OsStrExt,
    },
    path::Path,
};

extern "C" {
    fn openat(fd: c_int, path: *const c_char, flags: c_int, ...) -> c_int;
    fn statx(fd: c_int, path: *const c_char, flags: c_int, mask: u32, stat: *mut Stat) -> c_int;
    fn mmap(
        addr: *mut c_void,
        size: usize,
        prot: c_int,
        flags: c_int,
        fd: c_int,
        offset: i64,
    ) -> *mut c_void;
    fn munmap(addr: *mut c_void, size: usize) -> c_int;
}

pub(super) fn create(dir: &File, suffix: &Path) -> io::Result<File> {
    const CREATE_NEW: i32 = 0o2000000 | 0o200 | 0o100 | 1; // CLOEXEC | EXCL | CREAT | WRONLY
    let path = CString::new(suffix.as_os_str().as_bytes())?;
    // SAFETY: Both arguments live through openat, which returns a new owned fd.
    let fd = unsafe { openat(dir.as_raw_fd(), path.as_ptr(), CREATE_NEW, 0o666u32) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: The successful open above transferred ownership to this caller.
    Ok(unsafe { File::from_raw_fd(fd) })
}

// Fixed Linux statx ABI. The unused suffix is reserved for newer kernels.
#[repr(C)]
#[derive(Default)]
struct Stat {
    mask: u32,
    block: u32,
    attributes: u64,
    links: u32,
    uid: u32,
    gid: u32,
    mode: u16,
    spare: u16,
    ino: u64,
    size: u64,
    blocks: u64,
    attributes_mask: u64,
    other_times: [u64; 6],
    seconds: i64,
    nanos: u32,
    reserved: u32,
    rest: [u64; 16],
}
const _: () = assert!(std::mem::size_of::<Stat>() == 256);

pub(super) fn metadata(dir: &File, name: &[u8], buf: &mut Vec<u8>) -> io::Result<()> {
    const NOFOLLOW: i32 = 0x100;
    const FIELDS: u32 = 0x343; // TYPE | MODE | MTIME | INO | SIZE
    let mut st = Stat::default();
    debug_assert_eq!(name.last(), Some(&0));
    // SAFETY: name is NUL-terminated and st is writable for the entire ABI record.
    if unsafe {
        statx(
            dir.as_raw_fd(),
            name.as_ptr().cast(),
            NOFOLLOW,
            FIELDS,
            &mut st,
        )
    } != 0
    {
        return Err(io::Error::last_os_error());
    }
    if st.mask & FIELDS != FIELDS || st.seconds < 0 {
        return Err(io::Error::other("incomplete file metadata"));
    }
    buf.extend(st.size.to_le_bytes());
    buf.extend((st.seconds as u128 * 1_000_000_000 + st.nanos as u128).to_le_bytes());
    buf.extend(st.ino.to_le_bytes());
    buf.extend(u32::from(st.mode).to_le_bytes());
    Ok(())
}

pub(super) struct Mapping {
    address: *mut c_void,
    size: usize,
}

impl Mapping {
    pub fn open(file: &File) -> Result<Option<Self>> {
        let size = usize::try_from(file.metadata()?.len())?;
        if size < 64 * 1024 {
            return Ok(None);
        }
        // SAFETY: Plans are written in a private staging directory. Once
        // published they are replaced by rename, never rewritten in place.
        // A private read-only mapping retains the old inode across a swap.
        let address = unsafe { mmap(std::ptr::null_mut(), size, 1, 2, file.as_raw_fd(), 0) };
        if address as isize == -1 {
            return Ok(None);
        }
        if address.is_null() {
            // SAFETY: Even a mapping at zero must be released.
            unsafe {
                munmap(address, size);
            }
            return Ok(None);
        }
        Ok(Some(Self { address, size }))
    }
    pub fn bytes(&self) -> &[u8] {
        // SAFETY: The mapping is readable for size bytes until self drops.
        unsafe { std::slice::from_raw_parts(self.address.cast(), self.size) }
    }
}

impl Drop for Mapping {
    fn drop(&mut self) {
        // SAFETY: This owner releases the original mapping exactly once.
        unsafe {
            munmap(self.address, self.size);
        }
    }
}
