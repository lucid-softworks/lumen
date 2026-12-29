//! Launch with the AppContainer, job and explicit handle list applied atomically.
//! Only the supervisor owns the job and profile. Windows 10 or later, 64-bit ABI.
use std::ffi::c_void;
use std::io::{self, PipeReader, PipeWriter};
use std::mem::{size_of, size_of_val, zeroed};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
use std::path::Path;
use std::ptr::{null, null_mut};

type Handle = RawHandle;

#[repr(C)]
struct JobLimits {
    process_time: i64,
    job_time: i64,
    flags: u32,
    working_set: [usize; 2],
    active_processes: u32,
    affinity: usize,
    priority: u32,
    scheduling: u32,
    io_counters: [u64; 6],
    process_memory: usize,
    job_memory: usize,
    peaks: [usize; 2],
}

#[repr(C)]
struct Capabilities {
    sid: Handle,
    capabilities: Handle,
    count: u32,
    reserved: u32,
}

#[repr(C)]
struct Startup {
    size: u32,
    strings: [*mut u16; 3],
    geometry: [u32; 7],
    flags: u32,
    show: u16,
    reserved_len: u16,
    reserved: Handle,
    stdin: Handle,
    stdout: Handle,
    stderr: Handle,
    attributes: Handle,
}

#[repr(C)]
struct Process {
    process: Handle,
    thread: Handle,
    pid: u32,
    tid: u32,
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateJobObjectW(security: Handle, name: *const u16) -> Handle;
    fn SetInformationJobObject(job: Handle, class: u32, data: *const JobLimits, len: u32) -> i32;
    fn SetHandleInformation(handle: Handle, mask: u32, flags: u32) -> i32;
    fn InitializeProcThreadAttributeList(
        list: Handle,
        count: u32,
        flags: u32,
        size: *mut usize,
    ) -> i32;
    fn UpdateProcThreadAttribute(
        list: Handle,
        flags: u32,
        key: usize,
        data: *const c_void,
        size: usize,
        previous: Handle,
        len: *mut usize,
    ) -> i32;
    fn DeleteProcThreadAttributeList(list: Handle);
    fn CreateProcessW(
        application: *const u16,
        command: *mut u16,
        process_security: Handle,
        thread_security: Handle,
        inherit: i32,
        flags: u32,
        environment: *const u16,
        directory: *const u16,
        startup: *mut Startup,
        process: *mut Process,
    ) -> i32;
    fn GetSystemDirectoryW(buffer: *mut u16, size: u32) -> u32;
    fn TerminateJobObject(job: Handle, status: u32) -> i32;
    fn WaitForSingleObject(handle: Handle, millis: u32) -> u32;
}

#[link(name = "userenv")]
unsafe extern "system" {
    fn CreateAppContainerProfile(
        name: *const u16,
        display: *const u16,
        description: *const u16,
        capabilities: Handle,
        count: u32,
        sid: *mut Handle,
    ) -> i32;
    fn DeleteAppContainerProfile(name: *const u16) -> i32;
}

#[link(name = "advapi32")]
unsafe extern "system" {
    fn FreeSid(sid: Handle) -> Handle;
}

#[link(name = "ole32")]
unsafe extern "system" {
    fn CoCreateGuid(guid: *mut [u32; 4]) -> i32;
}

fn check(success: i32) -> io::Result<()> {
    if success == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn hresult(hr: i32) -> io::Result<()> {
    if hr < 0 {
        Err(io::Error::other(format!("AppContainer HRESULT {hr:#x}")))
    } else {
        Ok(())
    }
}

struct Profile(Vec<u16>);
impl Drop for Profile {
    fn drop(&mut self) {
        // SAFETY: this profile was newly created and belongs to this request.
        unsafe {
            DeleteAppContainerProfile(self.0.as_ptr());
        }
    }
}

struct Sid(Handle);
impl Drop for Sid {
    fn drop(&mut self) {
        // SAFETY: CreateAppContainerProfile transfers ownership of the SID.
        unsafe {
            FreeSid(self.0);
        }
    }
}

struct Attributes(Vec<usize>);
impl Drop for Attributes {
    fn drop(&mut self) {
        // SAFETY: backing storage remains valid until after deletion.
        unsafe {
            DeleteProcThreadAttributeList(self.0.as_mut_ptr().cast());
        }
    }
}

pub(super) struct Worker {
    job: OwnedHandle,
    process: OwnedHandle,
    _profile: Profile,
}

impl Drop for Worker {
    fn drop(&mut self) {
        // SAFETY: handles remain owned through the wait and are closed before
        // profile deletion. The job also has KILL_ON_JOB_CLOSE.
        unsafe {
            TerminateJobObject(self.job.as_raw_handle(), 1);
            WaitForSingleObject(self.process.as_raw_handle(), u32::MAX);
        }
    }
}

pub(super) fn spawn(
    binary: &Path,
    cpu: u32,
    bytes: u64,
) -> io::Result<(Worker, PipeWriter, PipeReader)> {
    let mut path: Vec<u16> = binary.as_os_str().encode_wide().collect();
    if path.contains(&0) {
        return Err(io::Error::other("invalid worker path"));
    }
    path.push(0);
    // CreateProcessW resolves the AppContainer profile under LOCALAPPDATA.
    // Pass only required system paths, never the host's full environment.
    let mut environment = Vec::new();
    for key in ["LOCALAPPDATA", "SystemRoot"] {
        let value = std::env::var_os(key)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| io::Error::other(format!("missing {key} for AppContainer")))?;
        environment.extend(key.encode_utf16());
        environment.push(b'=' as u16);
        environment.extend(value.encode_wide());
        environment.push(0);
    }
    environment.push(0);
    let (stdin, input) = io::pipe()?;
    let (output, stdout) = io::pipe()?;
    let handles = [stdin.as_raw_handle(), stdout.as_raw_handle()];

    // SAFETY: the repr(C) layouts above mirror the Win64 SDK. All input
    // buffers, attribute values and handles outlive CreateProcessW. Every
    // successful acquisition is wrapped immediately for error-path cleanup.
    unsafe {
        let raw_job = CreateJobObjectW(null_mut(), null());
        if raw_job.is_null() {
            return Err(io::Error::last_os_error());
        }
        let job = OwnedHandle::from_raw_handle(raw_job);
        let mut limits: JobLimits = zeroed();
        limits.process_time = i64::from(cpu) * 10_000_000; // 100 ns units
        limits.active_processes = 1;
        limits.process_memory = bytes as usize;
        // PROCESS_TIME | ACTIVE_PROCESS | PROCESS_MEMORY | KILL_ON_JOB_CLOSE
        limits.flags = 0x2 | 0x8 | 0x100 | 0x2000;
        check(SetInformationJobObject(
            raw_job,
            9,
            &limits,
            size_of::<JobLimits>() as u32,
        ))?;

        let mut id = [0; 4];
        hresult(CoCreateGuid(&mut id))?;
        let name: Vec<u16> = format!(
            "Lumen.{:08x}{:08x}{:08x}{:08x}\0",
            id[0], id[1], id[2], id[3]
        )
        .encode_utf16()
        .collect();
        let mut sid = null_mut();
        hresult(CreateAppContainerProfile(
            name.as_ptr(),
            name.as_ptr(),
            name.as_ptr(),
            null_mut(),
            0,
            &mut sid,
        ))?;
        let profile = Profile(name);
        let sid = Sid(sid);
        let capabilities = Capabilities {
            sid: sid.0,
            capabilities: null_mut(),
            count: 0,
            reserved: 0,
        };
        let mut size = 0;
        InitializeProcThreadAttributeList(null_mut(), 3, 0, &mut size);
        if size == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut storage = vec![0usize; size.div_ceil(size_of::<usize>())];
        let list = storage.as_mut_ptr().cast();
        check(InitializeProcThreadAttributeList(list, 3, 0, &mut size))?;
        let _attributes = Attributes(storage);
        for handle in handles {
            check(SetHandleInformation(handle, 1, 1))?; // HANDLE_FLAG_INHERIT
        }
        for (key, value, len) in [
            (0x20002, handles.as_ptr().cast(), size_of_val(&handles)), // HANDLE_LIST
            (
                0x20009,
                (&raw const capabilities).cast(),
                size_of_val(&capabilities),
            ), // SECURITY_CAPABILITIES
            (0x2000d, (&raw const raw_job).cast(), size_of_val(&raw_job)), // JOB_LIST
        ] {
            check(UpdateProcThreadAttribute(
                list,
                0,
                key,
                value,
                len,
                null_mut(),
                null_mut(),
            ))?;
        }
        let mut directory = [0u16; 260];
        let len = GetSystemDirectoryW(directory.as_mut_ptr(), directory.len() as u32);
        if len == 0 || len as usize >= directory.len() {
            return Err(io::Error::other("cannot locate Windows system directory"));
        }
        let mut startup: Startup = zeroed();
        startup.size = size_of::<Startup>() as u32;
        startup.flags = 0x100; // STARTF_USESTDHANDLES
        startup.stdin = handles[0];
        startup.stdout = handles[1];
        startup.attributes = list;
        let mut info: Process = zeroed();
        // EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT | CREATE_NO_WINDOW
        check(CreateProcessW(
            path.as_ptr(),
            null_mut(),
            null_mut(),
            null_mut(),
            1,
            0x80000 | 0x400 | 0x8000000,
            environment.as_ptr(),
            directory.as_ptr(),
            &mut startup,
            &mut info,
        ))?;
        let process = OwnedHandle::from_raw_handle(info.process);
        drop(OwnedHandle::from_raw_handle(info.thread));
        Ok((
            Worker {
                job,
                process,
                _profile: profile,
            },
            input,
            output,
        ))
    }
}
