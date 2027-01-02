//! Junctions: links to a directory that need no privilege on Windows, unlike symbolic links.

use std::ffi::c_void;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::Path;

const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
const FSCTL_SET_REPARSE_POINT: u32 = 0x0009_00A4;
const IO_REPARSE_TAG_MOUNT_POINT: u32 = 0xA000_0003;
const MAXIMUM_REPARSE_DATA_BUFFER_SIZE: usize = 16 * 1024;
const ERROR_FILENAME_EXCED_RANGE: i32 = 206;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn DeviceIoControl(
        device: *mut c_void,
        code: u32,
        input: *const c_void,
        input_size: u32,
        output: *mut c_void,
        output_size: u32,
        returned: *mut u32,
        overlapped: *mut c_void,
    ) -> i32;
}

/// Creates `link` as a junction to `target`, which must be a full path. The target can be missing.
pub(crate) fn create(target: &Path, link: &Path) -> io::Result<()> {
    let data = reparse_data(target)?;
    // A junction is an empty directory with a reparse point.
    std::fs::create_dir(link)?;
    let result = set_reparse_point(link, &data);
    if result.is_err() {
        let _ = std::fs::remove_dir(link);
    }
    result
}

fn set_reparse_point(link: &Path, data: &[u16]) -> io::Result<()> {
    let directory = std::fs::OpenOptions::new()
        .write(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(link)?;
    let mut returned = 0;
    // SAFETY: `directory` and `data` outlive the synchronous call, and the input size is the exact
    // size of `data`. The call has no output buffer.
    let done = unsafe {
        DeviceIoControl(
            directory.as_raw_handle(),
            FSCTL_SET_REPARSE_POINT,
            data.as_ptr().cast(),
            size_of_val(data) as u32,
            std::ptr::null_mut(),
            0,
            &mut returned,
            std::ptr::null_mut(),
        )
    };
    if done == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// A `REPARSE_DATA_BUFFER` for a mount point. All of its fields are aligned to 16 bits.
fn reparse_data(target: &Path) -> io::Result<Vec<u16>> {
    let wide = |text: &str| text.encode_utf16().collect::<Vec<_>>();
    let target: Vec<u16> = target.as_os_str().encode_wide().collect();
    // The kernel reads the NT form of the path. Programs show the print name.
    let (prefix, rest) = if let Some(rest) = target.strip_prefix(&wide(r"\\?\")[..]) {
        (r"\??\", rest)
    } else if let Some(rest) = target.strip_prefix(&wide(r"\\")[..]) {
        (r"\??\UNC\", rest)
    } else {
        (r"\??\", &target[..])
    };
    let substitute = [&wide(prefix)[..], rest].concat();
    let bytes = |units: usize| units * size_of::<u16>();
    // Four fields of the mount point, and both names with their terminators.
    let length = bytes(4 + substitute.len() + 1 + target.len() + 1);
    // The tag, the length, and a reserved field come first.
    if bytes(4) + length > MAXIMUM_REPARSE_DATA_BUFFER_SIZE {
        return Err(io::Error::from_raw_os_error(ERROR_FILENAME_EXCED_RANGE));
    }
    let mut data = vec![
        IO_REPARSE_TAG_MOUNT_POINT as u16,
        (IO_REPARSE_TAG_MOUNT_POINT >> 16) as u16,
        length as u16,
        0,
        0,
        bytes(substitute.len()) as u16,
        bytes(substitute.len() + 1) as u16,
        bytes(target.len()) as u16,
    ];
    data.extend(substitute);
    data.push(0);
    data.extend(target);
    data.push(0);
    Ok(data)
}
