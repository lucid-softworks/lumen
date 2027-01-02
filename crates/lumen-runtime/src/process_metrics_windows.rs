//! CPU, memory and I/O use of this process on Windows, from the same calls as libuv.
use std::ffi::c_void;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetCurrentProcess() -> *mut c_void;
    fn GetProcessIoCounters(process: *mut c_void, counters: *mut IoCounters) -> i32;
    fn GetProcessTimes(
        process: *mut c_void,
        created: *mut u64,
        exited: *mut u64,
        kernel: *mut u64,
        user: *mut u64,
    ) -> i32;
    fn GlobalMemoryStatusEx(status: *mut MemoryStatus) -> i32;
    fn K32GetProcessMemoryInfo(
        process: *mut c_void,
        counters: *mut MemoryCounters,
        size: u32,
    ) -> i32;
}

/// `PROCESS_MEMORY_COUNTERS`.
#[repr(C)]
#[derive(Default)]
struct MemoryCounters {
    size: u32,
    page_faults: u32,
    peak_working_set: usize,
    working_set: usize,
    pool_and_pagefile: [usize; 6],
}

#[repr(C)]
#[derive(Default)]
struct IoCounters {
    reads: u64,
    writes: u64,
    others: u64,
    bytes: [u64; 3],
}

#[repr(C)]
#[derive(Default)]
struct MemoryStatus {
    length: u32,
    load: u32,
    total_physical: u64,
    available_physical: u64,
    other: [u64; 5],
}

#[derive(Default)]
pub(super) struct Metrics {
    pub rss_bytes: u64,
    pub max_rss_kib: u64,
    pub user_micros: u64,
    pub system_micros: u64,
    pub page_faults: u64,
    pub reads: u64,
    pub writes: u64,
    pub available_memory: u64,
}

pub(super) fn metrics() -> std::io::Result<Metrics> {
    let mut memory = MemoryCounters {
        size: std::mem::size_of::<MemoryCounters>() as u32,
        ..Default::default()
    };
    let mut io = IoCounters::default();
    let mut status = MemoryStatus {
        length: std::mem::size_of::<MemoryStatus>() as u32,
        ..Default::default()
    };
    // Each time is a FILETIME, a 64-bit count of 100 ns in two halves with the low one first.
    let (mut created, mut exited, mut kernel, mut user) = (0, 0, 0, 0);
    // SAFETY: every pointer refers to a writable local of the documented size, and the handle
    // of the own process is a constant that needs no closing.
    let ok = unsafe {
        let process = GetCurrentProcess();
        K32GetProcessMemoryInfo(process, &mut memory, memory.size) != 0
            && GetProcessTimes(process, &mut created, &mut exited, &mut kernel, &mut user) != 0
            && GetProcessIoCounters(process, &mut io) != 0
            && GlobalMemoryStatusEx(&mut status) != 0
    };
    if !ok {
        return Err(std::io::Error::last_os_error());
    }
    Ok(Metrics {
        rss_bytes: memory.working_set as u64,
        max_rss_kib: memory.peak_working_set as u64 / 1024,
        user_micros: user / 10,
        system_micros: kernel / 10,
        page_faults: memory.page_faults.into(),
        reads: io.reads,
        writes: io.writes,
        available_memory: status.available_physical,
    })
}
