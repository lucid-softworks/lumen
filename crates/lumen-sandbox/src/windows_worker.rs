//! The supervisor applies the job and AppContainer during CreateProcessW.
//! Reject a worker launched directly before it reads a frame.
use std::ffi::c_void;
use std::io;
use std::ptr::null_mut;

#[link(name = "advapi32")]
unsafe extern "system" {
    fn GetTokenInformation(
        token: *mut c_void,
        class: i32,
        value: *mut u32,
        size: u32,
        len: *mut u32,
    ) -> i32;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn IsProcessInJob(process: *mut c_void, job: *mut c_void, result: *mut i32) -> i32;
    fn SetErrorMode(mode: u32) -> u32;
}

pub fn verify() -> io::Result<()> {
    let mut container = 0;
    let mut len = 0;
    let mut in_job = 0;
    // SAFETY: GetCurrentProcessToken and GetCurrentProcess are Win32 pseudo
    // handles. TokenIsAppContainer (29) returns a DWORD. No handles are retained.
    unsafe {
        SetErrorMode(0x1 | 0x2); // Suppress critical-error and crash dialogs.
        if GetTokenInformation(-4isize as _, 29, &mut container, 4, &mut len) == 0
            || IsProcessInJob(-1isize as _, null_mut(), &mut in_job) == 0
        {
            return Err(io::Error::last_os_error());
        }
    }
    if container == 0 || in_job == 0 {
        return Err(io::Error::other("missing worker AppContainer or job"));
    }
    // CreateProcessW needs this path to provision the AppContainer. Remove
    // the profile location before constructing the engine or reading a script.
    std::env::remove_var("LOCALAPPDATA");
    Ok(())
}
