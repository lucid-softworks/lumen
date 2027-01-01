//! IANA time-zone lookups over the generated [`crate::tzdata`] offset tables.

use crate::tzdata::{Zone, LINKS, ZONES};

mod recurring;

/// The canonical registry name for a case-insensitive IANA zone id (`None` if unknown).
pub fn canonicalize(name: &str) -> Option<&'static str> {
    // The UTC aliases canonicalize to "UTC"; the GMT/Greenwich family stays as "Etc/GMT" (resolved
    // below through the link table), and Etc/GMT+N remain distinct fixed-offset zones.
    let lc = name.to_ascii_lowercase();
    if matches!(
        lc.as_str(),
        "utc"
            | "etc/utc"
            | "etc/uct"
            | "uct"
            | "universal"
            | "etc/universal"
            | "zulu"
            | "etc/zulu"
            | "gmt"
            | "etc/gmt"
            | "etc/gmt0"
            | "gmt0"
            | "gmt+0"
            | "gmt-0"
            | "etc/gmt+0"
            | "etc/gmt-0"
            | "etc/greenwich"
            | "greenwich"
    ) {
        return Some("UTC");
    }
    if let Some(z) = ZONES.iter().find(|z| z.name.eq_ignore_ascii_case(name)) {
        return Some(z.name);
    }
    LINKS
        .iter()
        .find(|(a, _)| a.eq_ignore_ascii_case(name))
        .map(|(_, canon)| *canon)
}

/// The registry name for a case-insensitive zone id, PRESERVING aliases (an input of "Asia/Calcutta"
/// stays "Asia/Calcutta", not the canonical "Asia/Kolkata"). Temporal keeps the identifier as given;
/// only `equals`/`compare` canonicalize. `None` if the id is unknown.
pub fn registry_name(name: &str) -> Option<&'static str> {
    if name.eq_ignore_ascii_case("UTC") {
        return Some("UTC");
    }
    if let Some(z) = ZONES.iter().find(|z| z.name.eq_ignore_ascii_case(name)) {
        return Some(z.name);
    }
    LINKS
        .iter()
        .find(|(a, _)| a.eq_ignore_ascii_case(name))
        .map(|(a, _)| *a)
}

/// Every canonical IANA zone name in the registry (for `Intl.supportedValuesOf("timeZone")`).
pub fn canonical_zone_names() -> Vec<&'static str> {
    ZONES.iter().map(|z| z.name).collect()
}

fn zone(name: &str) -> Option<&'static Zone> {
    let canon = canonicalize(name)?;
    ZONES.iter().find(|z| z.name == canon)
}

pub(crate) struct SystemZone {
    pub name: &'static str,
    pub rules: &'static Zone,
}

/// Resolve the host ID once. The date being converted determines the offset.
pub(crate) fn system() -> &'static SystemZone {
    static SYSTEM: std::sync::OnceLock<SystemZone> = std::sync::OnceLock::new();
    SYSTEM.get_or_init(|| {
        let name = std::env::var("TZ").ok();
        #[cfg(windows)]
        let name = name.or_else(windows_zone);
        // The table shares identical transitions under one name. Keep the host
        // identifier (e.g. Europe/Berlin, not the table key Arctic/Longyearbyen).
        let id = name.as_deref().and_then(registry_name).unwrap_or("UTC");
        let rules = zone(id).expect("registry names have bundled zone rules");
        let name = if rules.name == "UTC" { "UTC" } else { id };
        SystemZone { name, rules }
    })
}

/// Windows provides IANA IDs via the system ICU library starting with Windows 10
/// 1903. Resolve it at runtime so older systems can still start and fall back to UTC.
#[cfg(windows)]
fn windows_zone() -> Option<String> {
    use std::ffi::{c_char, c_void};

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LoadLibraryExA(name: *const c_char, file: *mut c_void, flags: u32) -> *mut c_void;
        fn GetProcAddress(module: *mut c_void, name: *const c_char) -> *mut c_void;
        fn FreeLibrary(module: *mut c_void) -> i32;
    }

    const LOAD_LIBRARY_SEARCH_SYSTEM32: u32 = 0x800;
    type GetZone = unsafe extern "C" fn(*mut u16, i32, *mut i32) -> i32;
    let mut id = [0u16; 128];
    let mut status = 0;
    // SAFETY: Look up only the system ICU export with its documented C signature.
    // Both strings are NUL-terminated, the output buffer has the stated capacity
    // in UTF-16 code units, and the function pointer never outlives the module.
    let len = unsafe {
        let lib = LoadLibraryExA(
            c"icu.dll".as_ptr(),
            std::ptr::null_mut(),
            LOAD_LIBRARY_SEARCH_SYSTEM32,
        );
        if lib.is_null() {
            return None;
        }
        let addr = GetProcAddress(lib, c"ucal_getDefaultTimeZone".as_ptr());
        let len = if addr.is_null() {
            0
        } else {
            let get_zone: GetZone = std::mem::transmute(addr);
            get_zone(id.as_mut_ptr(), id.len() as i32, &mut status)
        };
        FreeLibrary(lib);
        len
    };
    if status > 0 || len <= 0 {
        return None;
    }
    String::from_utf16(id.get(..len as usize)?).ok()
}

impl Zone {
    fn before(&self, index: usize) -> i32 {
        if index == 0 {
            self.initial
        } else {
            self.transitions[index - 1].1
        }
    }

    // Keep all explicitly recorded changes, including one-off exceptions.
    fn beyond_table(&self, sec: i64) -> Option<impl DoubleEndedIterator<Item = (i64, i32)>> {
        let &(last, _) = self.transitions.last()?;
        if sec < last {
            return None;
        }
        Some(recurring::near(self.name, sec)?.filter(move |&(at, _)| at > last))
    }

    pub(crate) fn offset_at(&self, epoch_sec: i64) -> i32 {
        if let Some((_, offset)) = self
            .beyond_table(epoch_sec)
            .and_then(|mut changes| changes.rfind(|&(at, _)| at <= epoch_sec))
        {
            return offset;
        }
        self.before(self.transitions.partition_point(|&(t, _)| t <= epoch_sec))
    }

    /// ECMA-262 UTC(t) uses the earlier offset for both skipped and repeated clock
    /// times. Switch at the later of the two local readings of each transition.
    pub(crate) fn offset_at_wall_time(&self, wall_sec: i64) -> i32 {
        // All supported offsets are less than a day from UTC.
        let start = self
            .transitions
            .partition_point(|&(t, _)| t <= wall_sec - 86_400);
        let mut before = self.before(start);
        let extra = self.beyond_table(wall_sec + 86_400).into_iter().flatten();
        for (at, after) in self.transitions[start..].iter().copied().chain(extra) {
            if wall_sec < at + i64::from(before.max(after)) {
                break;
            }
            before = after;
        }
        before
    }
}

/// The UTC offset (seconds) in effect at `epoch_sec` for a named zone.
pub fn offset_at(name: &str, epoch_sec: i64) -> Option<i32> {
    Some(zone(name)?.offset_at(epoch_sec))
}

/// The epoch-second of the next (`forward`) or previous offset transition strictly after/before
/// `epoch_sec`, or `None` when the zone has no further transition in that direction.
pub fn next_transition(name: &str, epoch_sec: i64, forward: bool) -> Option<i64> {
    let z = zone(name)?;
    let ts = z.transitions;
    let mut extra = z.beyond_table(epoch_sec).into_iter().flatten();
    let change = if forward {
        ts.iter()
            .copied()
            .find(|&(t, _)| t > epoch_sec)
            .or_else(|| extra.find(|&(t, _)| t > epoch_sec))
    } else {
        extra
            .rfind(|&(t, _)| t < epoch_sec)
            .or_else(|| ts.iter().copied().rfind(|&(t, _)| t < epoch_sec))
    };
    change.map(|(t, _)| t).filter(|&t| t <= 8_640_000_000_000)
}
