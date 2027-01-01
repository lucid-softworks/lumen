//! Host data for node:os. Keep changing values out of the startup snapshot.
use lumen_host::{Ctx, Value};
#[cfg(unix)]
use std::ffi::{c_char, CStr};

#[cfg(windows)]
#[path = "os_windows.rs"]
mod windows;

#[cfg(target_os = "macos")]
fn sysctl<const N: usize>(name: &CStr) -> [u8; N] {
    unsafe extern "C" {
        fn sysctlbyname(
            name: *const c_char,
            out: *mut std::ffi::c_void,
            size: *mut usize,
            new: *const std::ffi::c_void,
            len: usize,
        ) -> i32;
    }
    let mut value = [0u8; N];
    let mut size = N;
    // SAFETY: the output buffer is writable for size bytes.
    unsafe {
        sysctlbyname(
            name.as_ptr(),
            value.as_mut_ptr().cast(),
            &mut size,
            std::ptr::null(),
            0,
        );
    }
    value
}

#[cfg(target_os = "macos")]
fn sysctl_text(name: &CStr) -> String {
    let bytes = sysctl::<1024>(name);
    CStr::from_bytes_until_nul(&bytes)
        .unwrap_or_default()
        .to_string_lossy()
        .trim()
        .to_owned()
}

pub(super) fn kernel() -> (String, String) {
    #[cfg(target_os = "macos")]
    {
        (sysctl_text(c"kern.osrelease"), sysctl_text(c"kern.version"))
    }
    #[cfg(windows)]
    {
        windows::kernel()
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let read = |path| {
            std::fs::read_to_string(path)
                .unwrap_or_default()
                .trim()
                .to_owned()
        };
        (
            read("/proc/sys/kernel/osrelease"),
            read("/proc/sys/kernel/version"),
        )
    }
}

#[cfg(windows)]
fn env_text(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

/// `os.homedir()`. Windows shells such as Git Bash set `HOME` to a path of their own.
pub(super) fn home() -> String {
    #[cfg(windows)]
    {
        env_text("USERPROFILE")
            .or_else(windows::profile_directory)
            .unwrap_or_default()
    }
    #[cfg(not(windows))]
    {
        std::env::var("HOME")
            .or_else(|_| std::env::var("USERPROFILE"))
            .unwrap_or_default()
    }
}

/// `os.tmpdir()`. On Windows, `std::env::temp_dir` prefers `TMP` and ends the path with a
/// backslash. Node prefers `TEMP` and removes one, except after a drive.
pub(super) fn tmpdir() -> String {
    #[cfg(windows)]
    {
        let path = env_text("TEMP")
            .or_else(|| env_text("TMP"))
            .unwrap_or_else(|| {
                let root = env_text("SystemRoot").or_else(|| env_text("windir"));
                format!(r"{}\temp", root.unwrap_or_default())
            });
        match path.strip_suffix('\\') {
            Some(short) if !short.is_empty() && !short.ends_with(':') => short.to_owned(),
            _ => path,
        }
    }
    #[cfg(not(windows))]
    {
        std::env::temp_dir().to_string_lossy().into_owned()
    }
}

pub(super) fn hostname(_ctx: &mut Ctx, _: Value, _: &[Value]) -> Result<Value, Value> {
    #[cfg(unix)]
    {
        unsafe extern "C" {
            fn gethostname(buf: *mut c_char, len: usize) -> i32;
        }
        let mut buf = [0u8; 256];
        // SAFETY: buf is writable for the supplied length. Check termination separately.
        if unsafe { gethostname(buf.as_mut_ptr().cast(), buf.len()) } == 0 {
            if let Ok(name) = CStr::from_bytes_until_nul(&buf) {
                return Ok(Value::from_string(name.to_string_lossy().into_owned()));
            }
        }
    }
    #[cfg(windows)]
    if let Some(name) = windows::hostname() {
        return Ok(Value::from_string(name));
    }
    Ok(Value::from_string(
        std::env::var("HOSTNAME").unwrap_or_else(|_| "localhost".into()),
    ))
}

pub(super) fn memory(ctx: &mut Ctx, _: Value, _: &[Value]) -> Result<Value, Value> {
    #[cfg(target_os = "macos")]
    let (total, free) = (
        u64::from_ne_bytes(sysctl(c"hw.memsize")),
        (u64::from_ne_bytes(sysctl(c"vm.page_free_count"))
            + u64::from_ne_bytes(sysctl(c"vm.page_inactive_count")))
            * u64::from_ne_bytes(sysctl(c"hw.pagesize")),
    );
    #[cfg(windows)]
    let (total, free) = windows::memory();
    #[cfg(not(any(target_os = "macos", windows)))]
    let (total, free) = {
        let data = std::fs::read_to_string("/proc/meminfo").unwrap_or_default();
        let kb = |key: &str| {
            data.lines()
                .find_map(|line| {
                    line.strip_prefix(key)?
                        .split_whitespace()
                        .next()?
                        .parse::<u64>()
                        .ok()
                })
                .unwrap_or(0)
        };
        (kb("MemTotal:") * 1024, kb("MemAvailable:") * 1024)
    };
    Ok(ctx.make_array(vec![Value::Num(total as f64), Value::Num(free as f64)]))
}

pub(super) fn uptime(_ctx: &mut Ctx, _: Value, _: &[Value]) -> Result<Value, Value> {
    #[cfg(target_os = "macos")]
    let seconds = {
        let boot = i64::from_ne_bytes(sysctl::<16>(c"kern.boottime")[..8].try_into().unwrap());
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs_f64()
            - boot as f64
    };
    #[cfg(windows)]
    let seconds = windows::uptime();
    #[cfg(not(any(target_os = "macos", windows)))]
    let seconds = std::fs::read_to_string("/proc/uptime")
        .ok()
        .and_then(|s| s.split_whitespace().next()?.parse().ok())
        .unwrap_or(0.0);
    Ok(Value::Num(seconds))
}

pub(super) fn loadavg(ctx: &mut Ctx, _: Value, _: &[Value]) -> Result<Value, Value> {
    #[cfg(not(unix))]
    let loads = [0.0; 3];
    #[cfg(unix)]
    let loads = {
        let mut loads = [0.0; 3];
        unsafe extern "C" {
            fn getloadavg(out: *mut f64, count: i32) -> i32;
        }
        // SAFETY: the array has space for all three samples.
        unsafe {
            getloadavg(loads.as_mut_ptr(), 3);
        }
        loads
    };
    Ok(ctx.make_array(loads.into_iter().map(Value::Num).collect()))
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(super) fn user_info(ctx: &mut Ctx, _: Value, _: &[Value]) -> Result<Value, Value> {
    #[repr(C)]
    struct Passwd {
        name: *const c_char,
        password: *const c_char,
        uid: u32,
        gid: u32,
        #[cfg(target_os = "macos")]
        change: i64,
        #[cfg(target_os = "macos")]
        class: *const c_char,
        gecos: *const c_char,
        home: *const c_char,
        shell: *const c_char,
        #[cfg(target_os = "macos")]
        expire: i64,
        #[cfg(target_os = "macos")]
        fields: i32,
    }
    unsafe extern "C" {
        fn geteuid() -> u32;
        fn getpwuid_r(
            uid: u32,
            entry: *mut Passwd,
            buf: *mut c_char,
            size: usize,
            result: *mut *mut Passwd,
        ) -> i32;
    }
    // Some libcs append private fields after the common prefix.
    let mut entry = [0u64; 32];
    let mut result = std::ptr::null_mut();
    let mut buf = vec![0u8; 16384];
    // SAFETY: getpwuid_r fills entry and stores the strings in our live buffer.
    let rc = unsafe {
        getpwuid_r(
            geteuid(),
            entry.as_mut_ptr().cast(),
            buf.as_mut_ptr().cast(),
            buf.len(),
            &mut result,
        )
    };
    if rc != 0 || result.is_null() {
        return Err(ctx.make_error("Error", "Unable to look up effective user"));
    }
    let entry = unsafe { &*result };
    let obj = Value::Obj(ctx.new_object());
    for (key, p) in [
        ("username", entry.name),
        ("homedir", entry.home),
        ("shell", entry.shell),
    ] {
        let v = if p.is_null() {
            Value::Null
        } else {
            Value::from_string(unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned())
        };
        let _ = ctx.set_member(&obj, key, v);
    }
    let _ = ctx.set_member(&obj, "uid", Value::Num(entry.uid as f64));
    let _ = ctx.set_member(&obj, "gid", Value::Num(entry.gid as f64));
    Ok(obj)
}

#[cfg(windows)]
pub(super) fn user_info(ctx: &mut Ctx, _: Value, _: &[Value]) -> Result<Value, Value> {
    let Some(username) = windows::username() else {
        return Err(ctx.make_error("Error", "Unable to look up effective user"));
    };
    let obj = Value::Obj(ctx.new_object());
    for (key, value) in [
        ("uid", Value::Num(-1.0)),
        ("gid", Value::Num(-1.0)),
        ("username", Value::from_string(username)),
        (
            "homedir",
            Value::from_string(windows::profile_directory().unwrap_or_else(home)),
        ),
        ("shell", Value::Null),
    ] {
        let _ = ctx.set_member(&obj, key, value);
    }
    Ok(obj)
}

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
pub(super) fn user_info(_ctx: &mut Ctx, _: Value, _: &[Value]) -> Result<Value, Value> {
    Ok(Value::Undefined)
}

pub(super) fn cpus(ctx: &mut Ctx, _: Value, _: &[Value]) -> Result<Value, Value> {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    let mut rows = Vec::new();
    #[cfg(windows)]
    let rows = windows::cpus()
        .into_iter()
        .map(|cpu| {
            let mut row = vec![
                Value::from_string(cpu.model),
                Value::Num(f64::from(cpu.speed)),
            ];
            row.extend(cpu.times.map(Value::Num));
            ctx.make_array(row)
        })
        .collect();
    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    let rows = Vec::new();
    #[cfg(target_os = "linux")]
    {
        // /proc/stat reports USER_HZ (100 on Linux x86_64 and arm64), not kernel HZ.
        let info = std::fs::read_to_string("/proc/cpuinfo").unwrap_or_default();
        let mut details = std::collections::HashMap::new();
        for block in info.split("\n\n") {
            let field = |key: &str| {
                block
                    .lines()
                    .filter_map(|line| line.split_once(':'))
                    .find_map(|(k, v)| (k.trim() == key).then(|| v.trim()))
            };
            if let Some(id) = field("processor") {
                let model = field("model name")
                    .or_else(|| field("Processor"))
                    .unwrap_or(std::env::consts::ARCH);
                let speed = field("cpu MHz")
                    .and_then(|v| v.parse::<f64>().ok())
                    .unwrap_or(0.0);
                details.insert(id, (model, speed.round()));
            }
        }
        let stat = std::fs::read_to_string("/proc/stat").unwrap_or_default();
        for line in stat.lines() {
            let mut fields = line.split_whitespace();
            let Some(id) = fields
                .next()
                .and_then(|s| s.strip_prefix("cpu"))
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let (model, speed) = details.get(id).copied().unwrap_or(("unknown", 0.0));
            let mut row = vec![Value::str(model), Value::Num(speed)];
            for i in 0..6 {
                let field = fields.next();
                if i == 4 {
                    continue;
                } // iowait is not part of Node’s times object.
                let ticks = field.and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
                row.push(Value::Num(ticks as f64 * 10.0));
            }
            rows.push(ctx.make_array(row));
        }
    }
    #[cfg(target_os = "macos")]
    {
        unsafe extern "C" {
            fn mach_host_self() -> u32;
            static mach_task_self_: u32;
            fn host_processor_info(
                host: u32,
                flavor: i32,
                count: *mut u32,
                info: *mut *mut u32,
                len: *mut u32,
            ) -> i32;
            fn vm_deallocate(task: u32, address: usize, size: usize) -> i32;
            fn mach_port_deallocate(task: u32, port: u32) -> i32;
        }
        let model = sysctl_text(c"machdep.cpu.brand_string");
        let speed = u64::from_ne_bytes(sysctl(c"hw.cpufrequency")) / 1_000_000;
        let (mut count, mut info, mut len) = (0, std::ptr::null_mut(), 0);
        // SAFETY: PROCESSOR_CPU_LOAD_INFO returns len integer ticks in groups of four.
        // Copy before releasing the Mach allocation and the host send right.
        let ticks = unsafe {
            let host = mach_host_self();
            let rc = host_processor_info(host, 2, &mut count, &mut info, &mut len);
            mach_port_deallocate(mach_task_self_, host);
            if rc == 0 && !info.is_null() {
                let data = std::slice::from_raw_parts(info, len as usize).to_vec();
                vm_deallocate(mach_task_self_, info as usize, len as usize * 4);
                data
            } else {
                Vec::new()
            }
        };
        for cpu in ticks.chunks_exact(4) {
            let ms = |i: usize| Value::Num(cpu[i] as f64 * 10.0);
            rows.push(ctx.make_array(vec![
                Value::str(&model),
                Value::Num(speed as f64),
                ms(0),
                ms(3),
                ms(1),
                ms(2),
                Value::Num(0.0),
            ]));
        }
    }
    Ok(ctx.make_array(rows))
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(super) fn interfaces(ctx: &mut Ctx, _: Value, _: &[Value]) -> Result<Value, Value> {
    use std::net::{Ipv4Addr, Ipv6Addr};
    #[repr(C)]
    struct Ifaddrs {
        next: *mut Ifaddrs,
        name: *const c_char,
        flags: u32,
        addr: *const u8,
        mask: *const u8,
        dst: *const u8,
        data: *const u8,
    }
    unsafe extern "C" {
        fn getifaddrs(head: *mut *mut Ifaddrs) -> i32;
        fn freeifaddrs(head: *mut Ifaddrs);
    }
    struct List(*mut Ifaddrs);
    impl Drop for List {
        fn drop(&mut self) {
            unsafe { freeifaddrs(self.0) }
        }
    }
    let mut head = std::ptr::null_mut();
    // SAFETY: getifaddrs initializes the head on success. List owns all referenced
    // strings and sockaddr records until the end of traversal.
    if unsafe { getifaddrs(&mut head) } != 0 {
        return Err(ctx.make_error("Error", std::io::Error::last_os_error().to_string()));
    }
    let list = List(head);
    let mut macs = std::collections::HashMap::new();
    let mut addresses = Vec::new();
    let mut ptr = list.0;
    while !ptr.is_null() {
        let item = unsafe { &*ptr };
        ptr = item.next;
        if item.addr.is_null() || item.name.is_null() || item.flags & 1 == 0 {
            continue;
        }
        let name = unsafe { CStr::from_ptr(item.name) }
            .to_string_lossy()
            .into_owned();
        // Linux has sa_family_t at offset 0, Darwin has sa_len then sa_family.
        #[cfg(target_os = "linux")]
        let family = unsafe { item.addr.cast::<u16>().read_unaligned() };
        #[cfg(target_os = "macos")]
        let family = unsafe { *item.addr.add(1) as u16 };
        #[cfg(target_os = "linux")]
        let (link, inet6) = (17, 10);
        #[cfg(target_os = "macos")]
        let (link, inet6) = (18, 30);
        if family == link {
            // AF_PACKET sockaddr_ll vs AF_LINK sockaddr_dl (name precedes address).
            #[cfg(target_os = "linux")]
            let (offset, len) = unsafe { (12, *item.addr.add(11)) };
            #[cfg(target_os = "macos")]
            let (offset, len) = unsafe { (8 + *item.addr.add(5) as usize, *item.addr.add(6)) };
            #[cfg(target_os = "macos")]
            if offset + len as usize > unsafe { *item.addr } as usize {
                continue;
            }
            if len == 6 {
                let bytes = unsafe { std::slice::from_raw_parts(item.addr.add(offset), 6) };
                macs.insert(
                    name,
                    bytes
                        .iter()
                        .map(|b| format!("{b:02x}"))
                        .collect::<Vec<_>>()
                        .join(":"),
                );
            }
            continue;
        }
        if item.mask.is_null() {
            continue;
        }
        // Both ABIs place sin_addr at byte 4 and sin6_addr at byte 8. Darwin may
        // truncate a netmask's trailing zero bytes, so pad those locally.
        unsafe fn bytes<const N: usize>(p: *const u8, offset: usize) -> [u8; N] {
            let mut out = [0; N];
            #[cfg(target_os = "macos")]
            let n = N.min((unsafe { *p } as usize).saturating_sub(offset));
            #[cfg(target_os = "linux")]
            let n = N;
            if n > 0 {
                unsafe { std::ptr::copy_nonoverlapping(p.add(offset), out.as_mut_ptr(), n) }
            }
            out
        }
        let (addr, mask, prefix, kind, scope) = if family == 2 {
            let ip = Ipv4Addr::from(unsafe { bytes::<4>(item.addr, 4) });
            let mask = Ipv4Addr::from(unsafe { bytes::<4>(item.mask, 4) });
            (
                ip.to_string(),
                mask.to_string(),
                u32::from(mask).leading_ones(),
                "IPv4",
                0,
            )
        } else if family == inet6 {
            let ip = Ipv6Addr::from(unsafe { bytes::<16>(item.addr, 8) });
            let mask = Ipv6Addr::from(unsafe { bytes::<16>(item.mask, 8) });
            let scope = u32::from_ne_bytes(unsafe { bytes(item.addr, 24) });
            (
                ip.to_string(),
                mask.to_string(),
                u128::from(mask).leading_ones(),
                "IPv6",
                scope,
            )
        } else {
            continue;
        };
        addresses.push((name, addr, mask, prefix, kind, scope, item.flags & 8 != 0));
    }
    let mut rows = Vec::new();
    for (name, addr, mask, prefix, kind, scope, internal) in addresses {
        let mac = macs
            .get(&name)
            .map(String::as_str)
            .unwrap_or("00:00:00:00:00:00");
        rows.push(ctx.make_array(vec![
            Value::str(&name),
            Value::str(&addr),
            Value::str(&mask),
            Value::str(kind),
            Value::str(mac),
            Value::Bool(internal),
            Value::from_string(format!("{addr}/{prefix}")),
            Value::Num(scope as f64),
        ]));
    }
    Ok(ctx.make_array(rows))
}

#[cfg(windows)]
pub(super) fn interfaces(ctx: &mut Ctx, _: Value, _: &[Value]) -> Result<Value, Value> {
    let list = windows::interfaces().map_err(|e| ctx.make_error("Error", e.to_string()))?;
    let rows = list
        .into_iter()
        .map(|item| {
            ctx.make_array(vec![
                Value::str(&item.name),
                Value::from_string(item.address.to_string()),
                Value::from_string(item.netmask().to_string()),
                Value::str(if item.address.is_ipv4() {
                    "IPv4"
                } else {
                    "IPv6"
                }),
                Value::str(&item.mac),
                Value::Bool(item.internal),
                Value::from_string(format!("{}/{}", item.address, item.prefix)),
                Value::Num(f64::from(item.scope)),
            ])
        })
        .collect();
    Ok(ctx.make_array(rows))
}

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
pub(super) fn interfaces(ctx: &mut Ctx, _: Value, _: &[Value]) -> Result<Value, Value> {
    Ok(ctx.make_array(vec![]))
}
