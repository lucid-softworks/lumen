//! The size of a Windows volume for `fs.statfs`.

use std::io;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;

/// Returned for the path of a file.
const ERROR_DIRECTORY: i32 = 267;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetDiskFreeSpaceW(
        directory: *const u16,
        sectors_per_cluster: *mut u32,
        bytes_per_sector: *mut u32,
        free_clusters: *mut u32,
        clusters: *mut u32,
    ) -> i32;
    fn GetDiskFreeSpaceExW(
        directory: *const u16,
        available: *mut u64,
        total: *mut u64,
        free: *mut u64,
    ) -> i32;
}

/// The size of a cluster in bytes, then the number of all clusters, of the free ones, and of those
/// that the user may take, for the volume that holds `path`.
pub fn disk_space(path: &str) -> io::Result<[u64; 4]> {
    let path = Path::new(path);
    match directory_space(path) {
        Err(error) if error.raw_os_error() == Some(ERROR_DIRECTORY) => {
            directory_space(&std::path::absolute(path)?.join(".."))
        }
        result => result,
    }
}

fn directory_space(directory: &Path) -> io::Result<[u64; 4]> {
    let directory: Vec<u16> = directory.as_os_str().encode_wide().chain([0]).collect();
    let (mut sectors, mut bytes, mut clusters, mut free_clusters) = (0, 0, 0, 0);
    let (mut available, mut total, mut free) = (0, 0, 0);
    // The counts of the first call have 32 bits, so only the size of a cluster comes from it.
    // SAFETY: `directory` is NUL-terminated and every other pointer is a local variable.
    let done = unsafe {
        GetDiskFreeSpaceW(
            directory.as_ptr(),
            &mut sectors,
            &mut bytes,
            &mut free_clusters,
            &mut clusters,
        ) != 0
            && GetDiskFreeSpaceExW(directory.as_ptr(), &mut available, &mut total, &mut free) != 0
    };
    if !done {
        return Err(io::Error::last_os_error());
    }
    let size = (u64::from(sectors) * u64::from(bytes)).max(1);
    Ok([size, total / size, free / size, available / size])
}
