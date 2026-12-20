//! Content-addressed hard-link store and restricted npm tar reader.
use super::{Package, Result};
use lumen_node::sha512_base64;
use std::{
    env, fs,
    io::{self, Write},
    path::{Component, Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

fn intact(path: &Path, executable: bool) -> bool {
    let Ok(meta) = path.symlink_metadata() else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o7777 != if executable { 0o555 } else { 0o444 } {
            return false;
        }
    }
    meta.is_file()
}

fn publish(path: &Path, data: &[u8], executable: bool) -> Result<()> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let tmp = path.with_file_name(format!(
        ".tmp-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let mut file = fs::File::create_new(&tmp)?;
    let result = (|| -> io::Result<()> {
        file.write_all(data)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(fs::Permissions::from_mode(if executable {
                0o555
            } else {
                0o444
            }))?;
        }
        drop(file);
        match fs::hard_link(&tmp, path) {
            Ok(()) => fs::remove_file(&tmp),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                // Another worker may have published identical content. Keep its inode.
                if intact(path, executable) && fs::read(path)? == data {
                    fs::remove_file(&tmp)
                } else {
                    fs::rename(&tmp, path)
                }
            }
            Err(e) => Err(e),
        }
    })();
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    Ok(result?)
}

pub(super) fn root() -> Result<PathBuf> {
    let store = match env::var_os("LUMEN_STORE_DIR") {
        Some(dir) => PathBuf::from(dir),
        None => PathBuf::from(env::var_os("HOME").ok_or("set HOME or LUMEN_STORE_DIR")?)
            .join(".lumen/store/v1"),
    };
    if !store.is_dir() {
        fs::create_dir_all(&store)?;
    }
    Ok(store.canonicalize()?)
}

fn key(integrity: &str) -> Result<String> {
    let hash = integrity
        .strip_prefix("sha512-")
        .ok_or("expected SHA-512 integrity")?;
    if hash.len() != 88
        || !hash
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"+/=".contains(&b))
    {
        return Err("invalid SHA-512 integrity".into());
    }
    Ok(hash.replace('/', "_"))
}

fn digest(data: &[u8]) -> String {
    sha512_base64(data).replace('/', "_")
}

// A package index is published only after verifying the archive and storing
// every file. The checksum binds the file list to its archive's store key.
fn index(store: &Path, archive: &str) -> Result<String> {
    let data = fs::read_to_string(store.join("index").join(archive))?;
    let (checksum, body) = data.split_once('\n').ok_or("missing index checksum")?;
    if checksum != digest(format!("{archive}\n{body}").as_bytes()) {
        return Err("invalid index checksum".into());
    }
    Ok(body.to_owned())
}

fn files(body: &str) -> impl Iterator<Item = Result<(&str, &Path)>> {
    body.lines().map(|line| {
        let (file, path) = line.split_once('\t').ok_or("invalid file index")?;
        let hash = file.strip_suffix(".exec").unwrap_or(file);
        if hash.len() != 88
            || !hash
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"+_=".contains(&b))
        {
            return Err("invalid file key".into());
        }
        let (_, suffix) = relative(Path::new(path))?;
        Ok((file, suffix))
    })
}

// Resolve the two long common prefixes once per indexed package.
#[cfg(target_os = "linux")]
struct Linker(fs::File, fs::File);

#[cfg(target_os = "linux")]
impl Linker {
    fn new(store: &Path, target: &Path) -> io::Result<Self> {
        Ok(Self(fs::File::open(store)?, fs::File::open(target)?))
    }
    fn link(&self, source: &Path, dest: &Path) -> io::Result<()> {
        use std::{
            ffi::{c_char, CString},
            os::{fd::AsRawFd, unix::ffi::OsStrExt},
        };
        extern "C" {
            fn linkat(
                from: i32,
                source: *const c_char,
                to: i32,
                dest: *const c_char,
                flags: i32,
            ) -> i32;
        }
        let source = CString::new(source.as_os_str().as_bytes())?;
        let dest = CString::new(dest.as_os_str().as_bytes())?;
        // SAFETY: the directory descriptors and both NUL-terminated paths live through the call.
        if unsafe {
            linkat(
                self.0.as_raw_fd(),
                source.as_ptr(),
                self.1.as_raw_fd(),
                dest.as_ptr(),
                0,
            )
        } == 0
        {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }
}

// One base64 digit distributes files over 64 directories. A second
// digit made small cold installs create thousands of mostly empty shards.
fn blob_path(key: &str) -> PathBuf {
    Path::new(&key[..1]).join(key)
}

fn link(store: &Path, target: &Path, body: &str) -> Result<()> {
    fs::create_dir_all(target)?;
    #[cfg(target_os = "linux")]
    let linker = Linker::new(store, target)?;
    let mut dirs = std::collections::HashSet::new();
    for entry in files(body) {
        let (key, suffix) = entry?;
        let mut relative = blob_path(key);
        let mut source = store.join(&relative);
        let executable = key.ends_with(".exec");
        if !intact(&source, executable) {
            // Existing v1 stores can have indexed files without an archive.
            relative = Path::new(&key[..2]).join(key);
            source = store.join(&relative);
            if !intact(&source, executable) {
                return Err("damaged store entry".into());
            }
        }
        if digest(&fs::read(&source)?) != key.strip_suffix(".exec").unwrap_or(key) {
            return Err("damaged store entry".into());
        }
        if let Some(parent) = suffix.parent().filter(|p| !p.as_os_str().is_empty()) {
            if dirs.insert(parent) {
                fs::create_dir_all(target.join(parent))?;
            }
        }
        #[cfg(target_os = "linux")]
        linker.link(&relative, suffix)?;
        #[cfg(not(target_os = "linux"))]
        fs::hard_link(source, target.join(suffix))?;
    }
    if !target.join("package.json").is_file() {
        return Err("missing package.json in archive".into());
    }
    Ok(())
}

pub(super) fn install(
    store: &Path,
    workers: &super::registry::Workers,
    pkg: &Package,
    target: &Path,
    offline: bool,
) -> Result<String> {
    let archive = key(&pkg.integrity)?;
    if let Ok(body) = index(store, &archive) {
        if workers.disk.run(|| link(store, target, &body)).is_ok() {
            return Ok(body);
        }
        // A damaged entry may have left partial links in the staging tree.
        if target.exists() {
            fs::remove_dir_all(target)?;
        }
    }
    let path = store.join(format!("{archive}.tgz"));
    let mut tar = Tar::default();
    if let Some(data) = fs::read(&path).ok().filter(|data| digest(data) == archive) {
        tar.extract(target, &mut data.as_slice(), &workers.disk)?;
    } else if offline {
        return Err("offline cache miss".into());
    } else {
        let mut bytes = Vec::new();
        workers.network.run(|| {
            workers.client.get_stream(&pkg.tarball, "*/*", |input| {
                let mut input = Download {
                    input,
                    bytes: &mut bytes,
                    hash: Default::default(),
                };
                let result = tar.extract(target, &mut input, &workers.disk);
                // Drain even a malformed archive so integrity errors take precedence.
                io::copy(&mut input, &mut io::sink())?;
                if input.hash.finish_base64().replace('/', "_") != archive {
                    return Err(io::Error::other("integrity mismatch"));
                }
                result.map_err(io::Error::other)
            })
        })?;
        publish(&path, &bytes, false)?;
    }
    let body = workers.disk.run(|| tar.commit(store, target))?;
    let checksum = digest(format!("{archive}\n{body}").as_bytes());
    publish(
        &store.join("index").join(archive),
        format!("{checksum}\n{body}").as_bytes(),
        false,
    )?;
    Ok(body)
}

pub(super) fn entries(body: &str) -> impl Iterator<Item = Result<&Path>> {
    files(body).map(|entry| entry.map(|(_, path)| path))
}

fn field(bytes: &[u8]) -> Result<&str> {
    Ok(std::str::from_utf8(
        bytes.split(|&b| b == 0).next().unwrap_or_default(),
    )?)
}
fn octal(bytes: &[u8]) -> Result<usize> {
    Ok(usize::from_str_radix(field(bytes)?.trim(), 8)?)
}

fn relative(path: &Path) -> Result<(&std::ffi::OsStr, &Path)> {
    let mut parts = path.components();
    let Some(Component::Normal(root)) = parts.next() else {
        return Err("unsafe archive path".into());
    };
    let tail = parts.as_path();
    // Keep the package's dependency directory reserved. Nested fixtures
    // (e.g. resolve's tests) are ordinary files inside the package.
    if tail.as_os_str().is_empty()
        || !tail.components().enumerate().all(|(i,c)| matches!(c,Component::Normal(s) if i != 0 || !s.eq_ignore_ascii_case("node_modules")))
    {
        return Err("unsafe archive path".into());
    }
    Ok((root, tail))
}

struct Download<'a> {
    input: &'a mut dyn io::Read,
    bytes: &'a mut Vec<u8>,
    hash: lumen_node::Sha512,
}

impl io::Read for Download<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.input.read(buf)?;
        self.hash.update(&buf[..n]);
        self.bytes.extend_from_slice(&buf[..n]);
        Ok(n)
    }
}

// Extract into the private staging directory. No file is visible through
// the store index or an installed tree until the full archive is verified.
#[derive(Default)]
struct Tar {
    body: String,
    root: Option<std::ffi::OsString>,
    long_path: Option<String>,
    dirs: std::collections::HashSet<PathBuf>,
    done: bool,
}

enum Payload {
    File {
        out: fs::File,
        hash: Box<lumen_node::Sha512>,
        path: String,
        executable: bool,
    },
    Duplicate {
        dest: PathBuf,
        hash: Box<lumen_node::Sha512>,
        executable: bool,
    },
    LongName(Vec<u8>),
    Pax(Vec<u8>),
    Directory,
}

impl Payload {
    fn write(&mut self, data: &[u8]) -> io::Result<()> {
        match self {
            Self::File { out, hash, .. } => {
                out.write_all(data)?;
                hash.update(data);
            }
            Self::Duplicate { hash, .. } => hash.update(data),
            Self::LongName(bytes) | Self::Pax(bytes) => bytes.extend_from_slice(data),
            Self::Directory => {}
        }
        Ok(())
    }
}

// Small packages stay on the download thread. Once an archive grows
// large, overlap inflation with hashing and writing the preceding chunks.
// Bound both the queued data and the number of live writers (one per
// active download). Join before the caller checks integrity or publishes.
fn unpack_stream(
    input: &mut dyn io::Read,
    consume: impl FnMut(&[u8]) -> Result<()> + Send,
) -> Result<()> {
    use std::sync::mpsc;
    std::thread::scope(|scope| {
        let mut local = Some(consume);
        let mut writer = None;
        let mut total = 0;
        let (tx, rx) = mpsc::sync_channel::<Vec<u8>>(3);
        let mut receiver = Some(rx);
        let result = lumen_host::deflate::gzip_stream(input, 512 << 20, |chunk| {
            total += chunk.len();
            if total <= 512 << 10 {
                return local.as_mut().unwrap()(chunk).map_err(|e| e.to_string());
            }
            if let Some(mut write) = local.take() {
                let rx = receiver.take().unwrap();
                writer = Some(scope.spawn(move || {
                    for bytes in rx {
                        write(&bytes).map_err(|e| e.to_string())?;
                    }
                    Ok::<_, String>(())
                }));
            }
            tx.send(chunk.to_vec())
                .map_err(|_| "archive writer stopped".to_owned())
        });
        drop(tx);
        if let Some(writer) = writer {
            writer.join().map_err(|_| "archive writer failed")??;
        }
        Ok(result?)
    })
}

impl Tar {
    fn extract(
        &mut self,
        target: &Path,
        input: &mut dyn io::Read,
        disk: &super::registry::Gate,
    ) -> Result<()> {
        let mut header = Vec::with_capacity(512);
        let mut current: Option<Payload> = None;
        let mut left = 0;
        let mut padding = 0;
        unpack_stream(input, |mut chunk| {
            // Hold a disk slot only while consuming inflated bytes, never
            // while waiting for the next network read.
            disk.run(|| -> Result<()> {
                while !chunk.is_empty() && !self.done {
                    if padding > 0 {
                        let n = padding.min(chunk.len());
                        padding -= n;
                        chunk = &chunk[n..];
                    } else if let Some(payload) = &mut current {
                        let n = left.min(chunk.len());
                        payload.write(&chunk[..n])?;
                        left -= n;
                        chunk = &chunk[n..];
                        if left == 0 {
                            self.finish(current.take().unwrap())?;
                            padding = (512 - octal(&header[124..136])? % 512) % 512;
                            header.clear();
                        }
                    } else {
                        let n = (512 - header.len()).min(chunk.len());
                        header.extend_from_slice(&chunk[..n]);
                        chunk = &chunk[n..];
                        if header.len() == 512 {
                            if header.iter().all(|&b| b == 0) {
                                self.done = true;
                                header.clear();
                                break;
                            }
                            left = octal(&header[124..136])?;
                            let entry = self.begin(target, &header, left)?;
                            if left == 0 {
                                self.finish(entry)?;
                                header.clear();
                            } else {
                                current = Some(entry);
                            }
                        }
                    }
                }
                Ok(())
            })
        })?;
        if !header.is_empty() || padding != 0 {
            return Err("truncated tar entry".into());
        }
        if !target.join("package.json").is_file() {
            return Err("missing package.json in archive".into());
        }
        Ok(())
    }

    fn begin(&mut self, target: &Path, header: &[u8], size: usize) -> Result<Payload> {
        let sum: usize = header
            .iter()
            .enumerate()
            .map(|(i, &b)| {
                if (148..156).contains(&i) {
                    32
                } else {
                    b as usize
                }
            })
            .sum();
        if sum != octal(&header[148..156])? {
            return Err("invalid tar checksum".into());
        }
        match header[156] {
            b'L' | b'x' | b'g' if size > 1 << 20 => return Err("oversized tar metadata".into()),
            b'L' => return Ok(Payload::LongName(Vec::new())),
            b'x' => return Ok(Payload::Pax(Vec::new())),
            // Global PAX comments (e.g. git archive commit IDs) do not
            // specify a file. Never use global records as a pathname.
            b'g' => return Ok(Payload::Directory),
            b'5' => return Ok(Payload::Directory),
            0 | b'0' => (),
            _ => return Err("unsupported archive entry".into()),
        }
        let name = field(&header[..100])?;
        let prefix = field(&header[345..500])?;
        let path = self.long_path.take().unwrap_or_else(|| {
            if prefix.is_empty() {
                name.into()
            } else {
                format!("{prefix}/{name}")
            }
        });
        let (first, suffix) = relative(Path::new(&path))?;
        if self.root.get_or_insert_with(|| first.to_owned()) != first {
            return Err("multiple archive roots".into());
        }
        if path.contains(['\n', '\r', '\t', '\0']) {
            return Err("unsafe archive filename".into());
        }
        let executable = octal(&header[100..108])? & 0o111 != 0;
        let dest = target.join(suffix);
        let parent = dest.parent().unwrap();
        if self.dirs.insert(parent.to_owned()) {
            fs::create_dir_all(parent)?;
        }
        let out = match fs::File::create_new(&dest) {
            Ok(out) => out,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists && intact(&dest, executable) => {
                return Ok(Payload::Duplicate {
                    dest,
                    hash: Default::default(),
                    executable,
                })
            }
            Err(e) => return Err(e.into()),
        };
        Ok(Payload::File {
            out,
            hash: Default::default(),
            path,
            executable,
        })
    }

    fn finish(&mut self, payload: Payload) -> Result<()> {
        match payload {
            Payload::LongName(bytes) => self.long_path = Some(field(&bytes)?.to_owned()),
            Payload::Pax(bytes) => {
                for line in std::str::from_utf8(&bytes)?.lines() {
                    if let Some((_, value)) = line.split_once(" path=") {
                        self.long_path = Some(value.to_owned());
                    }
                }
            }
            Payload::Directory => self.long_path = None,
            Payload::Duplicate {
                dest,
                hash,
                executable,
            } => {
                if !intact(&dest, executable)
                    || hash.finish_base64() != sha512_base64(&fs::read(dest)?)
                {
                    return Err("conflicting duplicate archive entry".into());
                }
            }
            Payload::File {
                out,
                hash,
                path,
                executable,
            } => {
                let mut file = hash.finish_base64().replace('/', "_");
                if executable {
                    file.push_str(".exec");
                }
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    out.set_permissions(fs::Permissions::from_mode(if executable {
                        0o555
                    } else {
                        0o444
                    }))?;
                }
                self.body.push_str(&file);
                self.body.push('\t');
                self.body.push_str(&path);
                self.body.push('\n');
                drop(out);
            }
        }
        Ok(())
    }

    fn commit(self, store: &Path, target: &Path) -> Result<String> {
        #[cfg(target_os = "linux")]
        let linker = Linker::new(target, store)?;
        for entry in files(&self.body) {
            let (key, suffix) = entry?;
            let relative = blob_path(key);
            #[cfg(target_os = "linux")]
            let linked = linker.link(suffix, &relative);
            #[cfg(not(target_os = "linux"))]
            let linked = fs::hard_link(target.join(suffix), store.join(&relative));
            if linked.is_ok() {
                continue;
            }
            let mut linked = linked;
            let path = target.join(suffix);
            let blob = store.join(relative);
            if matches!(&linked, Err(e) if e.kind() == io::ErrorKind::NotFound) {
                fs::create_dir_all(blob.parent().unwrap())?;
                linked = fs::hard_link(&path, &blob);
            }
            match linked {
                Ok(()) => (),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                    let executable = key.ends_with(".exec");
                    if !intact(&blob, executable)
                        || digest(&fs::read(&blob)?) != key.strip_suffix(".exec").unwrap_or(key)
                    {
                        publish(&blob, &fs::read(&path)?, executable)?;
                    }
                    fs::remove_file(&path)?;
                    fs::hard_link(&blob, &path)?;
                }
                Err(e) => return Err(e.into()),
            }
        }
        Ok(self.body)
    }
}

#[test]
fn archive_paths_stay_inside_one_package_root() {
    for (path, accepted) in [
        ("fixture/package.json", true),
        ("fixture/../outside", false),
        ("fixture/node_modules/other", false),
        ("fixture/test/node_modules/other", true),
        ("fixture/test/node_modules/../../escape", false),
        ("/absolute/package.json", false),
    ] {
        assert_eq!(relative(Path::new(path)).is_ok(), accepted);
    }
}

#[test]
fn large_archive_handoff_preserves_order_and_writer_errors() {
    let bytes: Vec<_> = (0..1_500_000).map(|n| (n % 251) as u8).collect();
    let mut gzip = lumen_host::deflate::gzip_compress(&bytes);
    let mut output = Vec::new();
    unpack_stream(&mut gzip.as_slice(), |chunk| {
        output.extend_from_slice(chunk);
        Ok(())
    })
    .unwrap();
    assert_eq!(output, bytes);

    let mut written = 0;
    let error = unpack_stream(&mut gzip.as_slice(), |chunk| {
        written += chunk.len();
        if written > 512 << 10 {
            return Err("staging write failed".into());
        }
        Ok(())
    })
    .unwrap_err();
    assert_eq!(error.to_string(), "staging write failed");

    gzip.pop();
    assert!(unpack_stream(&mut gzip.as_slice(), |_| Ok(())).is_err());
}
