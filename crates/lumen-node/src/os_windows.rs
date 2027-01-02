//! Windows host data for node:os, read from the same system calls as libuv.
use std::ffi::c_void;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

const ERROR_SUCCESS: u32 = 0;
const ERROR_BUFFER_OVERFLOW: u32 = 111;
const ERROR_NO_DATA: u32 = 232;
const ERROR_NOT_FOUND: u32 = 1168;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetComputerNameExW(kind: i32, buffer: *mut u16, size: *mut u32) -> i32;
    fn CloseHandle(handle: *mut c_void) -> i32;
    fn GetCurrentProcess() -> *mut c_void;
    fn GetTickCount64() -> u64;
    fn GlobalMemoryStatusEx(status: *mut MemoryStatus) -> i32;
}

#[link(name = "advapi32")]
unsafe extern "system" {
    fn GetUserNameW(buffer: *mut u16, size: *mut u32) -> i32;
    fn OpenProcessToken(process: *mut c_void, access: u32, token: *mut *mut c_void) -> i32;
    fn RegGetValueW(
        key: *mut c_void,
        subkey: *const u16,
        value: *const u16,
        flags: u32,
        kind: *mut u32,
        data: *mut c_void,
        size: *mut u32,
    ) -> u32;
}

#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtQuerySystemInformation(class: i32, info: *mut c_void, size: u32, written: *mut u32)
        -> i32;
    fn RtlGetVersion(info: *mut VersionInfo) -> i32;
}

#[link(name = "userenv")]
unsafe extern "system" {
    fn GetUserProfileDirectoryW(token: *mut c_void, buffer: *mut u16, size: *mut u32) -> i32;
}

#[link(name = "iphlpapi")]
unsafe extern "system" {
    fn GetAdaptersAddresses(
        family: u32,
        flags: u32,
        reserved: *mut c_void,
        addresses: *mut Adapter,
        size: *mut u32,
    ) -> u32;
}

#[repr(C)]
struct MemoryStatus {
    length: u32,
    load: u32,
    total_physical: u64,
    available_physical: u64,
    total_page_file: u64,
    available_page_file: u64,
    total_virtual: u64,
    available_virtual: u64,
    available_extended_virtual: u64,
}

#[repr(C)]
struct VersionInfo {
    size: u32,
    major: u32,
    minor: u32,
    build: u32,
    platform: u32,
    service_pack: [u16; 128],
}

/// `SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION`, in units of 100 ns.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct ProcessorTimes {
    idle: i64,
    kernel: i64,
    user: i64,
    dpc: i64,
    interrupt: i64,
    interrupt_count: u32,
}

#[repr(C)]
struct SocketAddress {
    address: *const u8,
    length: i32,
}

/// The start of `IP_ADAPTER_UNICAST_ADDRESS_LH`.
#[repr(C)]
struct Unicast {
    length_and_flags: u64,
    next: *const Unicast,
    address: SocketAddress,
    prefix_origin: i32,
    suffix_origin: i32,
    dad_state: i32,
    valid_lifetime: u32,
    preferred_lifetime: u32,
    lease_lifetime: u32,
    prefix_length: u8,
}

/// The start of `IP_ADAPTER_ADDRESSES_LH`.
#[repr(C)]
struct Adapter {
    length_and_index: u64,
    next: *const Adapter,
    name: *const u8,
    unicast: *const Unicast,
    anycast: *const c_void,
    multicast: *const c_void,
    dns_server: *const c_void,
    dns_suffix: *const u16,
    description: *const u16,
    friendly_name: *const u16,
    physical_address: [u8; 8],
    physical_address_length: u32,
    flags: u32,
    mtu: u32,
    kind: u32,
    status: i32,
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

/// The text before the first NUL.
fn narrow(buffer: &[u16]) -> String {
    let end = buffer.iter().position(|&c| c == 0).unwrap_or(buffer.len());
    String::from_utf16_lossy(&buffer[..end])
}

/// Reads a value below `HKEY_LOCAL_MACHINE` into `data` and returns whether it fit.
fn registry(subkey: &str, value: &str, flags: u32, data: *mut c_void, mut size: u32) -> bool {
    // The predefined handle is a sign-extended 32-bit constant.
    let local_machine = 0x8000_0002_u32 as i32 as isize as *mut c_void;
    let (subkey, value) = (wide(subkey), wide(value));
    // SAFETY: the names end in NUL and data is writable for size bytes.
    let status = unsafe {
        RegGetValueW(
            local_machine,
            subkey.as_ptr(),
            value.as_ptr(),
            flags,
            std::ptr::null_mut(),
            data,
            &mut size,
        )
    };
    status == ERROR_SUCCESS
}

fn registry_text(subkey: &str, value: &str) -> Option<String> {
    const RRF_RT_REG_SZ: u32 = 2;
    let mut buffer = [0u16; 256];
    let size = std::mem::size_of_val(&buffer) as u32;
    registry(
        subkey,
        value,
        RRF_RT_REG_SZ,
        buffer.as_mut_ptr().cast(),
        size,
    )
    .then(|| narrow(&buffer))
}

fn registry_number(subkey: &str, value: &str) -> Option<u32> {
    const RRF_RT_REG_DWORD: u32 = 0x10;
    let mut number = 0u32;
    registry(subkey, value, RRF_RT_REG_DWORD, (&raw mut number).cast(), 4).then_some(number)
}

/// `os.release()` and `os.version()`.
pub(super) fn kernel() -> (String, String) {
    let mut info = VersionInfo {
        size: std::mem::size_of::<VersionInfo>() as u32,
        major: 0,
        minor: 0,
        build: 0,
        platform: 0,
        service_pack: [0; 128],
    };
    // GetVersionEx reports an older release to programs without a manifest.
    // SAFETY: info is writable and states its own size.
    unsafe { RtlGetVersion(&mut info) };
    let release = format!("{}.{}.{}", info.major, info.minor, info.build);
    let mut version = registry_text(
        r"SOFTWARE\Microsoft\Windows NT\CurrentVersion",
        "ProductName",
    )
    .unwrap_or_default();
    // Windows 11 still has "Windows 10" in this value.
    if info.major == 10 && info.build >= 22000 {
        if let Some(edition) = version.strip_prefix("Windows 10") {
            version = format!("Windows 11{edition}");
        }
    }
    let service_pack = narrow(&info.service_pack);
    if !version.is_empty() && !service_pack.is_empty() {
        version = format!("{version} {service_pack}");
    }
    (release, version)
}

pub(super) fn hostname() -> Option<String> {
    const COMPUTER_NAME_DNS_HOSTNAME: i32 = 1;
    let mut buffer = [0u16; 256];
    let mut size = buffer.len() as u32;
    // SAFETY: buffer is writable for size units.
    let ok =
        unsafe { GetComputerNameExW(COMPUTER_NAME_DNS_HOSTNAME, buffer.as_mut_ptr(), &mut size) };
    (ok != 0).then(|| narrow(&buffer))
}

pub(super) fn username() -> Option<String> {
    let mut buffer = [0u16; 257];
    let mut size = buffer.len() as u32;
    // SAFETY: buffer is writable for size units.
    let ok = unsafe { GetUserNameW(buffer.as_mut_ptr(), &mut size) };
    (ok != 0).then(|| narrow(&buffer))
}

/// The profile directory of the user who runs the process.
pub(super) fn profile_directory() -> Option<String> {
    const TOKEN_QUERY: u32 = 8;
    let mut token = std::ptr::null_mut();
    // SAFETY: token is writable. The process handle is a constant that needs no closing.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return None;
    }
    let mut buffer = vec![0u16; 1024];
    let mut size = buffer.len() as u32;
    // SAFETY: token is open and buffer is writable for size units.
    let ok = unsafe {
        let ok = GetUserProfileDirectoryW(token, buffer.as_mut_ptr(), &mut size);
        CloseHandle(token);
        ok
    };
    (ok != 0).then(|| narrow(&buffer))
}

/// Total and available physical memory in bytes.
pub(super) fn memory() -> (u64, u64) {
    let mut status = MemoryStatus {
        length: std::mem::size_of::<MemoryStatus>() as u32,
        load: 0,
        total_physical: 0,
        available_physical: 0,
        total_page_file: 0,
        available_page_file: 0,
        total_virtual: 0,
        available_virtual: 0,
        available_extended_virtual: 0,
    };
    // SAFETY: status is writable and states its own size. A failed call leaves the zeros.
    unsafe { GlobalMemoryStatusEx(&mut status) };
    (status.total_physical, status.available_physical)
}

pub(super) fn uptime() -> f64 {
    // SAFETY: the call takes no arguments and cannot fail.
    unsafe { GetTickCount64() as f64 / 1000.0 }
}

pub(super) struct Cpu {
    pub model: String,
    pub speed: u32,
    /// user, nice, sys, idle and irq in milliseconds.
    pub times: [f64; 5],
}

pub(super) fn cpus() -> Vec<Cpu> {
    const PROCESSOR_PERFORMANCE_INFORMATION: i32 = 8;
    const STATUS_INFO_LENGTH_MISMATCH: i32 = 0xC000_0004_u32 as i32;
    let entry = std::mem::size_of::<ProcessorTimes>();
    let mut times = vec![ProcessorTimes::default(); 64];
    let written = loop {
        let mut written = 0;
        // SAFETY: times is writable for the size passed.
        let status = unsafe {
            NtQuerySystemInformation(
                PROCESSOR_PERFORMANCE_INFORMATION,
                times.as_mut_ptr().cast(),
                (times.len() * entry) as u32,
                &mut written,
            )
        };
        if status >= 0 {
            break written as usize / entry;
        }
        if status != STATUS_INFO_LENGTH_MISMATCH || times.len() >= 4096 {
            return Vec::new();
        }
        times.resize(times.len() * 2, ProcessorTimes::default());
    };
    times
        .iter()
        .take(written)
        .enumerate()
        .map(|(index, time)| {
            let key = format!(r"HARDWARE\DESCRIPTION\System\CentralProcessor\{index}");
            let ms = |ticks: i64| (ticks / 10_000) as f64;
            Cpu {
                // Some processors pad the name with spaces.
                model: registry_text(&key, "ProcessorNameString")
                    .map_or_else(|| "unknown".into(), |name| name.trim().to_owned()),
                speed: registry_number(&key, "~MHz").unwrap_or(0),
                // The kernel time includes the idle time.
                times: [
                    ms(time.user),
                    0.0,
                    ms(time.kernel - time.idle),
                    ms(time.idle),
                    ms(time.interrupt),
                ],
            }
        })
        .collect()
}

pub(super) struct Interface {
    pub name: String,
    pub address: IpAddr,
    pub prefix: u8,
    pub mac: String,
    pub internal: bool,
    pub scope: u32,
}

impl Interface {
    pub fn netmask(&self) -> IpAddr {
        let host_bits = |width: u32| width - u32::from(self.prefix).min(width);
        match self.address {
            IpAddr::V4(_) => {
                Ipv4Addr::from(u32::MAX.checked_shl(host_bits(32)).unwrap_or(0)).into()
            }
            IpAddr::V6(_) => {
                Ipv6Addr::from(u128::MAX.checked_shl(host_bits(128)).unwrap_or(0)).into()
            }
        }
    }
}

/// Reads an IPv4 or IPv6 `sockaddr` with its scope ID.
///
/// # Safety
/// `address` must be null or point to `length` readable bytes.
unsafe fn socket_address(address: *const u8, length: i32) -> Option<(IpAddr, u32)> {
    const AF_INET: u16 = 2;
    const AF_INET6: u16 = 23;
    if address.is_null() || length < 16 {
        return None;
    }
    let bytes = unsafe { std::slice::from_raw_parts(address, length as usize) };
    match u16::from_ne_bytes([bytes[0], bytes[1]]) {
        AF_INET => {
            let octets: [u8; 4] = bytes[4..8].try_into().ok()?;
            Some((Ipv4Addr::from(octets).into(), 0))
        }
        AF_INET6 => {
            let octets: [u8; 16] = bytes.get(8..24)?.try_into().ok()?;
            let scope = bytes.get(24..28)?.try_into().ok()?;
            Some((Ipv6Addr::from(octets).into(), u32::from_ne_bytes(scope)))
        }
        _ => None,
    }
}

/// The addresses of every interface that is up.
pub(super) fn interfaces() -> std::io::Result<Vec<Interface>> {
    const SKIP_ANYCAST_MULTICAST_AND_DNS: u32 = 2 | 4 | 8;
    const IF_TYPE_SOFTWARE_LOOPBACK: u32 = 24;
    const IF_OPER_STATUS_UP: i32 = 1;
    // Windows suggests 15 KB to avoid a second call. u64 keeps the records aligned.
    let mut buffer = vec![0u64; 15 * 1024 / 8];
    loop {
        let mut size = (buffer.len() * 8) as u32;
        // SAFETY: buffer is writable for size bytes.
        let status = unsafe {
            GetAdaptersAddresses(
                0,
                SKIP_ANYCAST_MULTICAST_AND_DNS,
                std::ptr::null_mut(),
                buffer.as_mut_ptr().cast(),
                &mut size,
            )
        };
        match status {
            ERROR_SUCCESS => break,
            // The list can grow between two calls.
            ERROR_BUFFER_OVERFLOW => buffer.resize((size as usize).div_ceil(8) + 128, 0),
            // No adapter has an address.
            ERROR_NO_DATA | ERROR_NOT_FOUND => return Ok(Vec::new()),
            _ => return Err(std::io::Error::from_raw_os_error(status as i32)),
        }
    }
    let mut rows = Vec::new();
    let mut next = buffer.as_ptr().cast::<Adapter>();
    // SAFETY: on success the buffer starts with a list of adapters. Every pointer in it
    // refers to the same buffer, which stays alive and unchanged during the traversal.
    while let Some(adapter) = unsafe { next.as_ref() } {
        next = adapter.next;
        if adapter.status != IF_OPER_STATUS_UP || adapter.friendly_name.is_null() {
            continue;
        }
        let name = unsafe {
            let length = (0..)
                .take_while(|&i| *adapter.friendly_name.add(i) != 0)
                .count();
            String::from_utf16_lossy(std::slice::from_raw_parts(adapter.friendly_name, length))
        };
        let mac = match adapter.physical_address_length {
            6 => &adapter.physical_address[..6],
            _ => &[0; 6],
        }
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<Vec<_>>()
        .join(":");
        let mut unicast = adapter.unicast;
        while let Some(entry) = unsafe { unicast.as_ref() } {
            unicast = entry.next;
            let found = unsafe { socket_address(entry.address.address, entry.address.length) };
            if let Some((address, scope)) = found {
                rows.push(Interface {
                    name: name.clone(),
                    address,
                    prefix: entry.prefix_length,
                    mac: mac.clone(),
                    internal: adapter.kind == IF_TYPE_SOFTWARE_LOOPBACK,
                    scope,
                });
            }
        }
    }
    Ok(rows)
}
