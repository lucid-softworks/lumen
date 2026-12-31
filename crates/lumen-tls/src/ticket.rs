//! Optional short-lived client sessions. The directory is explicitly
//! supplied by the caller, private to this uid and separate from packages.
use super::*;
use std::{
    fs,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

const MAX: usize = 16 * 1024;
type Session = c_void;
type Decode = unsafe extern "C" fn(*mut *mut Session, *mut *const u8, c_long) -> *mut Session;
type Encode = unsafe extern "C" fn(*const Session, *mut *mut u8) -> c_int;
type Set = unsafe extern "C" fn(*mut Ssl, *mut Session) -> c_int;
type Get = unsafe extern "C" fn(*const Ssl) -> *mut Session;
type Resumable = unsafe extern "C" fn(*const Session) -> c_int;
type Free = unsafe extern "C" fn(*mut Session);

fn private(meta: &fs::Metadata) -> bool {
    extern "C" {
        fn geteuid() -> u32;
    }
    // SAFETY: geteuid has no arguments or preconditions.
    meta.uid() == unsafe { geteuid() } && meta.mode() & 0o077 == 0
}
pub(super) fn path(dir: &Path, host: &str, slot: usize) -> Option<PathBuf> {
    if !dir.is_absolute()
        || !matches!(host, "registry.npmjs.org" | "npm.jsr.io")
        || std::env::var_os("SSL_CERT_FILE").is_some()
        || std::env::var_os("SSL_CERT_DIR").is_some()
    {
        return None;
    }
    let meta = dir.symlink_metadata().ok()?;
    if !meta.is_dir() || !private(&meta) {
        return None;
    }
    Some(dir.join(format!("lumen-h2-{host}-{slot}.session")))
}

fn temporary(path: &Path) -> PathBuf {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    path.with_extension(format!(
        "{}-{}.tmp",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ))
}

fn claim(path: &Path) -> Option<Vec<u8>> {
    let meta = path.symlink_metadata().ok()?;
    if !meta.is_file() || !private(&meta) || meta.nlink() != 1 {
        return None;
    }
    let claimed = temporary(path);
    fs::rename(path, &claimed).ok()?;
    let file = fs::File::open(&claimed);
    fs::remove_file(claimed).ok()?;
    let file = file.ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || !private(&meta) || meta.nlink() != 0 {
        return None;
    }
    if meta.modified().ok()?.elapsed().ok()? > Duration::from_secs(600) {
        return None;
    }
    let mut data = Vec::new();
    file.take(MAX as u64 + 1).read_to_end(&mut data).ok()?;
    (!data.is_empty() && data.len() <= MAX).then_some(data)
}

pub(super) fn restore(api: &Api, ssl: *mut Ssl, path: &Path) -> Option<()> {
    let data = claim(path)?;
    // SAFETY: ssl belongs to this live library. Decode is bounded by
    // data.len(). SSL_set_session retains its own reference on success.
    unsafe {
        let decode: Decode = api._ssl_lib.function("d2i_SSL_SESSION").ok()?;
        let set: Set = api._ssl_lib.function("SSL_set_session").ok()?;
        let free: Free = api._ssl_lib.function("SSL_SESSION_free").ok()?;
        let mut ptr = data.as_ptr();
        let session = decode(std::ptr::null_mut(), &mut ptr, data.len() as c_long);
        if !session.is_null() {
            if ptr == data.as_ptr().add(data.len()) {
                set(ssl, session);
            }
            free(session);
        }
    }
    api.error_queue();
    Some(())
}

pub(super) fn save(api: &Api, ssl: *mut Ssl, path: &Path) -> Option<()> {
    // SAFETY: the stream owns ssl and has exclusive access for this call.
    // Encode the referenced session into a sized buffer before releasing it.
    let bytes = unsafe {
        let get: Get = api._ssl_lib.function("SSL_get1_session").ok()?;
        let valid: Resumable = api._ssl_lib.function("SSL_SESSION_is_resumable").ok()?;
        let encode: Encode = api._ssl_lib.function("i2d_SSL_SESSION").ok()?;
        let free: Free = api._ssl_lib.function("SSL_SESSION_free").ok()?;
        let session = get(ssl);
        if session.is_null() {
            return None;
        }
        let mut data = Vec::new();
        if valid(session) == 1 {
            let len = encode(session, std::ptr::null_mut());
            if (1..=MAX as c_int).contains(&len) {
                data.resize(len as usize, 0);
                if encode(session, &mut data.as_mut_ptr()) != len {
                    data.clear();
                }
            }
        }
        free(session);
        data
    };
    if bytes.is_empty() {
        return None;
    }
    let tmp = temporary(path);
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)
        .ok()?;
    let result = file
        .write_all(&bytes)
        .and_then(|()| fs::hard_link(&tmp, path));
    let _ = fs::remove_file(tmp);
    result.ok()
}

#[test]
fn claims_private_tickets_once_and_rejects_public_files() {
    use std::os::unix::fs::PermissionsExt;
    let dir = std::env::temp_dir().join(format!("lumen-ticket-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let path = dir.join("test.session");
    fs::write(&path, b"fake").unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(claim(&path).is_none());
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(claim(&path).unwrap(), b"fake");
    assert!(claim(&path).is_none());
    fs::remove_dir(dir).unwrap();
}
