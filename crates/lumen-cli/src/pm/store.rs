//! Content-addressed hard-link store and restricted npm tar reader.
use super::Result;
use lumen_node::sha512_base64;
use std::{
    env, fs,
    io::{self, Read, Write},
    path::{Component, Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
};

fn intact(path: &Path, _executable: bool) -> bool {
    let Ok(meta) = path.symlink_metadata() else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o7777 != if _executable { 0o555 } else { 0o444 } {
            return false;
        }
    }
    meta.is_file()
}

// A create-new descriptor remains writable even if the final mode is read-only.
// On macOS setting the mode up front avoids a second metadata mutation for
// every extracted file. A restrictive umask can still require correction.
fn create_file(path: &Path, _executable: bool) -> io::Result<fs::File> {
    let mut options = fs::OpenOptions::new();
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(if _executable { 0o555 } else { 0o444 });
    }
    options.write(true).create_new(true).open(path)
}

fn seal_file(file: &fs::File, executable: bool) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = if executable { 0o555 } else { 0o444 };
        #[cfg(target_os = "macos")]
        if file.metadata()?.permissions().mode() & 0o7777 == mode {
            return Ok(());
        }
        file.set_permissions(fs::Permissions::from_mode(mode))?;
    }
    #[cfg(not(unix))]
    let _ = (file, executable);
    Ok(())
}

enum Publication {
    CacheRecord,
    Blob { executable: bool },
}

fn publish(path: &Path, data: &[u8], kind: Publication) -> Result<()> {
    let executable = matches!(kind, Publication::Blob { executable: true });
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let tmp = path.with_file_name(format!(
        ".tmp-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let mut file = create_file(&tmp, executable)?;
    let result = (|| -> io::Result<()> {
        file.write_all(data)?;
        seal_file(&file, executable)?;
        drop(file);
        // Archives and indexes have no graph links. Concurrent verified
        // writers of the same key can atomically replace these records.
        // Preserve the winning inode for actual content-addressed files.
        if cfg!(unix) && matches!(kind, Publication::CacheRecord) {
            return fs::rename(&tmp, path);
        }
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
        None => {
            let home = env::var_os("HOME");
            #[cfg(windows)]
            let home = home.or_else(|| env::var_os("USERPROFILE"));
            PathBuf::from(home.ok_or("set LUMEN_STORE_DIR or configure your home directory")?)
                .join(".lumen/store/v1")
        }
    };
    if !store.is_dir() {
        fs::create_dir_all(&store)?;
    }
    Ok(store.canonicalize()?)
}

pub(super) fn validate_integrity(integrity: &str) -> Result<&str> {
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
    Ok(hash)
}

fn key(integrity: &str) -> Result<String> {
    Ok(validate_integrity(integrity)?.replace('/', "_"))
}

// The index contains one digest and path per file. Its size predicts
// linking work even after cached tarballs have been removed.
pub(super) fn estimate(store: &Path, integrity: &str) -> usize {
    let Ok(archive) = key(integrity) else {
        return 0;
    };
    let len = |path: PathBuf| fs::metadata(path).map_or(0, |m| m.len() as usize);
    len(store.join("index").join(&archive))
        .saturating_mul(32)
        .saturating_add(len(store.join(format!("{archive}.tgz"))))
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

pub(super) enum Source {
    Linked(String),
    Cached(Vec<u8>),
    Downloaded(Vec<u8>),
    Streaming(Box<dyn Read + Send>, Option<super::registry::Transfer>),
}

// A closed channel is never a successful EOF. Only the network worker can
// confirm the entire HTTP response was received, including chunk framing.
pub(super) struct Chunks {
    current: io::Cursor<Vec<u8>>,
    remaining: mpsc::Receiver<io::Result<Vec<u8>>>,
    recycle: mpsc::SyncSender<Vec<u8>>,
    done: bool,
}

impl Read for Chunks {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            let n = self.current.read(buf)?;
            if n != 0 || buf.is_empty() || self.done {
                return Ok(n);
            }
            let next = self
                .remaining
                .recv()
                .map_err(|_| io::Error::other("download interrupted"))??;
            self.done = next.is_empty();
            let old = std::mem::replace(&mut self.current, io::Cursor::new(next));
            let _ = self.recycle.try_send(old.into_inner());
        }
    }
}

pub(super) fn cached(
    store: &Path,
    workers: &super::registry::Workers,
    integrity: &str,
    target: &Path,
    offline: bool,
) -> Result<Option<Source>> {
    let archive = key(integrity)?;
    if let Ok(body) = index(store, &archive) {
        if workers.disk.run(|| link(store, target, &body)).is_ok() {
            return Ok(Some(Source::Linked(body)));
        }
        if target.exists() {
            fs::remove_dir_all(target)?;
            fs::create_dir(target)?;
        }
    }
    let path = store.join(format!("{archive}.tgz"));
    if let Some(data) = fs::read(&path).ok().filter(|data| digest(data) == archive) {
        return Ok(Some(Source::Cached(data)));
    }
    if offline {
        return Err("offline cache miss".into());
    }

    Ok(None)
}

pub(super) fn transfer(
    workers: &super::registry::Workers,
    tarball: &str,
    mut dispatch: impl FnMut(Source) -> io::Result<()>,
) -> Result<()> {
    // Hand off small responses in one piece. Larger downloads overlap
    // extraction with network reads, with at most four queued chunks.
    const CHUNK: usize = 128 << 10;
    let mut first = Vec::new();
    let mut stream = None;
    let result = workers.client.get_stream(tarball, "*/*", |input| {
        input.take(CHUNK as u64).read_to_end(&mut first)?;
        if first.len() < CHUNK {
            return Ok(());
        }
        let (tx, rx) = mpsc::sync_channel(4);
        let (recycle, spares) = mpsc::sync_channel(4);
        dispatch(Source::Streaming(
            Box::new(Chunks {
                recycle,
                current: io::Cursor::new(std::mem::take(&mut first)),
                remaining: rx,
                done: false,
            }),
            None,
        ))?;
        stream = Some(tx);
        loop {
            let mut chunk = spares
                .try_recv()
                .unwrap_or_else(|_| Vec::with_capacity(CHUNK));
            chunk.clear();
            input.take(CHUNK as u64).read_to_end(&mut chunk)?;
            if chunk.is_empty() {
                return Ok(());
            }
            stream
                .as_ref()
                .unwrap()
                .send(Ok(chunk))
                .map_err(|_| io::Error::other("extractor closed"))?;
        }
    });
    if let Some(tx) = stream {
        // The extractor owns this job now, including any transport error.
        let _ = tx.send(result.map(|_| Vec::new()).map_err(io::Error::other));
    } else {
        result?;
        dispatch(Source::Downloaded(first))?;
    }
    Ok(())
}

// Cold indexes have a private staging directory. Serialize duplicate
// digests (including error cleanup), while unrelated digests can be written
// directly in parallel. No reader sees this batch until all workers join.
pub(super) struct IndexBatch {
    dir: PathBuf,
    writers: [std::sync::Mutex<()>; 32],
}

impl IndexBatch {
    pub fn new(dir: PathBuf) -> io::Result<Self> {
        fs::create_dir(&dir)?;
        Ok(Self {
            dir,
            writers: Default::default(),
        })
    }

    fn write(&self, archive: &str, data: &[u8]) -> Result<()> {
        let slot = archive.as_bytes()[0] as usize % self.writers.len();
        let _guard = self.writers[slot].lock().unwrap();
        let path = self.dir.join(archive);
        match create_file(&path, false) {
            Ok(mut file) => {
                if let Err(e) = file.write_all(data).and_then(|_| seal_file(&file, false)) {
                    drop(file);
                    fs::remove_file(path)?;
                    return Err(e.into());
                }
                Ok(())
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                publish(&path, data, Publication::CacheRecord)
            }
            Err(e) => Err(e.into()),
        }
    }

    // Merge by key if a concurrent install has populated the directory.
    pub fn publish(&self, dest: &Path) -> io::Result<()> {
        if let Err(e) = fs::rename(&self.dir, dest) {
            if !matches!(
                e.kind(),
                io::ErrorKind::DirectoryNotEmpty | io::ErrorKind::AlreadyExists
            ) {
                return Err(e);
            }
            for entry in self.dir.read_dir()? {
                let entry = entry?;
                fs::rename(entry.path(), dest.join(entry.file_name()))?;
            }
        }
        Ok(())
    }
}

pub(super) fn install(
    store: &Path,
    workers: &super::registry::Workers,
    integrity: &str,
    target: &Path,
    staged_index: Option<&IndexBatch>,
    source: Source,
) -> Result<String> {
    let archive = key(integrity)?;
    let path = store.join(format!("{archive}.tgz"));
    let mut tar = Tar {
        blobs: workers.blobs.get().cloned(),
        ..Default::default()
    };
    tar.dirs.insert(PathBuf::new());
    match source {
        Source::Linked(body) => return Ok(body),
        Source::Cached(data) => tar.extract(target, &mut data.as_slice(), &workers.disk)?,
        Source::Downloaded(bytes) => {
            if digest(&bytes) != archive {
                return Err("integrity mismatch".into());
            }
            tar.extract(target, &mut bytes.as_slice(), &workers.disk)?;
            publish(&path, &bytes, Publication::CacheRecord)?;
        }
        Source::Streaming(mut chunks, transfer) => {
            let mut bytes = Vec::new();
            let mut input = Download {
                input: &mut chunks,
                bytes: &mut bytes,
                hash: Default::default(),
            };
            let result = tar.extract(target, &mut input, &workers.disk);
            io::copy(&mut input, &mut io::sink())?;
            drop(transfer);
            if input.hash.finish_base64().replace('/', "_") != archive {
                return Err("integrity mismatch".into());
            }
            result?;
            publish(&path, &bytes, Publication::CacheRecord)?;
        }
    }
    let body = workers
        .disk
        .run(|| tar.commit(store, target, &workers.disk))?;
    let checksum = digest(format!("{archive}\n{body}").as_bytes());
    let data = format!("{checksum}\n{body}");
    if let Some(batch) = staged_index {
        batch.write(&archive, data.as_bytes())?;
    } else {
        publish(
            &store.join("index").join(archive),
            data.as_bytes(),
            Publication::CacheRecord,
        )?;
    }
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

// A bit only predicts that a blob may be present. A hit always requires
// verification of both the staged link's mode and its full contents.
pub(super) struct Blobs {
    store: PathBuf,
    populated: bool,
    bits: Vec<AtomicU64>,
}
impl Blobs {
    pub fn new(store: &Path, populated: bool) -> Self {
        Self {
            store: store.into(),
            populated,
            bits: (0..4096).map(|_| AtomicU64::new(0)).collect(),
        }
    }
    fn seen(&self, key: &str) -> bool {
        if self.populated {
            return true;
        }
        let hash = key.as_bytes()[..4]
            .iter()
            .fold(0usize, |v, &b| v * 131 + b as usize);
        let mask = 1u64 << (hash % 64);
        self.bits[(hash / 64) % self.bits.len()].fetch_or(mask, Ordering::Relaxed) & mask != 0
    }
}

// Extract into the private staging directory. No file is visible through
// the store index or an installed tree until the full archive is verified.
#[derive(Default)]
struct Tar {
    blobs: Option<std::sync::Arc<Blobs>>,
    linked: std::collections::HashSet<PathBuf>,
    #[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
    directory: Option<std::sync::Arc<fs::File>>,
    body: String,
    root: Option<std::ffi::OsString>,
    long_path: Option<String>,
    dirs: std::collections::HashSet<PathBuf>,
    done: bool,
}

struct Entry {
    path: String,
    executable: bool,
}

enum Payload {
    Entry(Entry),
    File {
        out: fs::File,
        // Complete files are already hashed when opened. Allocate a state
        // only for files spanning multiple inflation windows.
        hash: Option<Box<lumen_node::Sha512>>,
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
                hash.get_or_insert_with(Default::default).update(data);
            }
            Self::Duplicate { hash, .. } => hash.update(data),
            Self::LongName(bytes) | Self::Pax(bytes) => bytes.extend_from_slice(data),
            Self::Entry(_) => unreachable!("unopened entry"),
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
        let (tx, rx) = mpsc::sync_channel::<(Vec<u8>, usize)>(3);
        let (recycle, spares) = mpsc::sync_channel(4);
        let mut recycle = Some(recycle);
        let mut receiver = Some(rx);
        let result = lumen_host::deflate::gzip_chunks(input, 512 << 20, |chunk| {
            total += chunk.bytes().len();
            if total <= 512 << 10 {
                return local.as_mut().unwrap()(chunk.bytes()).map_err(|e| e.to_string());
            }
            if let Some(mut write) = local.take() {
                let rx = receiver.take().unwrap();
                let recycle = recycle.take().unwrap();
                writer = Some(scope.spawn(move || {
                    for (bytes, start) in rx {
                        write(&bytes[start..]).map_err(|e| e.to_string())?;
                        let _ = recycle.try_send(bytes);
                    }
                    Ok::<_, String>(())
                }));
            }
            tx.send(
                chunk.exchange(
                    spares
                        .try_recv()
                        .unwrap_or_else(|_| Vec::with_capacity(132 << 10)),
                ),
            )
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
                let mut batch = Vec::new();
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
                            let entry = match entry {
                                Payload::Entry(file)
                                    if self.body.len() >= 8192 && left <= chunk.len() =>
                                {
                                    batch.push((file, &chunk[..left]));
                                    chunk = &chunk[left..];
                                    padding = (512 - left % 512) % 512;
                                    header.clear();
                                    continue;
                                }
                                Payload::Entry(file) if left <= chunk.len() => {
                                    self.complete(target, file, &chunk[..left])?;
                                    chunk = &chunk[left..];
                                    padding = (512 - left % 512) % 512;
                                    header.clear();
                                    continue;
                                }
                                Payload::Entry(file) => {
                                    self.batch(target, disk, std::mem::take(&mut batch))?;
                                    self.open(target, file)?
                                }
                                other => other,
                            };
                            if left == 0 {
                                self.finish(entry)?;
                                header.clear();
                            } else {
                                current = Some(entry);
                            }
                        }
                    }
                }
                self.batch(target, disk, batch)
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
        let parent = suffix.parent().unwrap();
        if !self.dirs.contains(parent) {
            let dir = target.join(parent);
            // Most nested parents are created in archive order.
            if parent.parent().is_some_and(|p| self.dirs.contains(p)) {
                match fs::create_dir(&dir) {
                    Ok(()) => (),
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists && dir.is_dir() => (),
                    Err(e) => return Err(e.into()),
                }
            } else {
                fs::create_dir_all(dir)?;
            }
            self.dirs.insert(parent.to_owned());
        }
        #[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
        if self.directory.is_none() {
            self.directory = Some(std::sync::Arc::new(fs::File::open(target)?));
        }
        Ok(Payload::Entry(Entry { path, executable }))
    }

    // Borrow complete file contents from the current inflation window.
    // Preserve archive order for duplicates and files spanning windows.
    fn batch(
        &mut self,
        target: &Path,
        disk: &super::registry::Gate,
        mut batch: Vec<(Entry, &[u8])>,
    ) -> Result<()> {
        if batch.len() >= 32 {
            if let Some(_permit) = disk.spare() {
                let mut paths = std::collections::HashSet::new();
                if batch.iter().all(|(e, _)| paths.insert(Path::new(&e.path))) {
                    let rest = batch.split_off(batch.len() / 2);
                    let mut other = Tar::default();
                    #[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
                    {
                        other.directory = self.directory.clone();
                    }
                    other.blobs = self.blobs.clone();
                    // Submit one owned contiguous batch. The caller retains
                    // the borrowed half and continues on this thread.
                    let mut owned = Vec::new();
                    let files: Vec<_> = rest
                        .into_iter()
                        .map(|(e, b)| {
                            let start = owned.len();
                            owned.extend_from_slice(b);
                            (e, start..owned.len())
                        })
                        .collect();
                    let dest = target.to_owned();
                    let task = disk.helpers.submit(true, move || -> Result<Self> {
                        for (e, span) in files {
                            other.complete(&dest, e, &owned[span])?;
                        }
                        Ok(other)
                    });
                    let local = self.write_files(target, batch);
                    let other = task.recv().map_err(|_| "file worker failed")??;
                    local?;
                    self.linked.extend(other.linked);
                    self.body.push_str(&other.body);
                    return Ok(());
                }
            }
        }
        self.write_files(target, batch)
    }

    fn write_files(&mut self, target: &Path, files: Vec<(Entry, &[u8])>) -> Result<()> {
        for (entry, bytes) in files {
            self.complete(target, entry, bytes)?;
        }
        Ok(())
    }

    fn complete(&mut self, target: &Path, entry: Entry, bytes: &[u8]) -> Result<()> {
        let mut key = digest(bytes);
        if entry.executable {
            key.push_str(".exec");
        }
        if let Some(blobs) = self.blobs.as_ref().filter(|b| b.seen(&key)) {
            let (_, suffix) = relative(Path::new(&entry.path))?;
            let dest = target.join(suffix);
            if fs::hard_link(blobs.store.join(blob_path(&key)), &dest).is_ok() {
                if intact(&dest, entry.executable)
                    && fs::read(&dest).is_ok_and(|data| data == bytes)
                {
                    self.linked.insert(suffix.to_owned());
                    self.record(&key, &entry.path);
                    return Ok(());
                }
                // Never write through an unverified hard link.
                fs::remove_file(dest)?;
            }
        }
        match self.open(target, entry)? {
            Payload::File {
                mut out,
                path,
                executable,
                ..
            } => {
                out.write_all(bytes)?;
                self.seal(out, executable, &key, &path)
            }
            mut duplicate => {
                duplicate.write(bytes)?;
                self.finish(duplicate)
            }
        }
    }

    fn record(&mut self, key: &str, path: &str) {
        self.body.push_str(key);
        self.body.push('\t');
        self.body.push_str(path);
        self.body.push('\n');
    }
    fn seal(&mut self, out: fs::File, _executable: bool, key: &str, path: &str) -> Result<()> {
        seal_file(&out, _executable)?;
        drop(out);
        self.record(key, path);
        Ok(())
    }

    fn open(&self, target: &Path, entry: Entry) -> Result<Payload> {
        let Entry { path, executable } = entry;
        let (_, suffix) = relative(Path::new(&path))?;
        #[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
        let opened = super::linux::create(self.directory.as_ref().unwrap(), suffix);
        #[cfg(not(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu")))]
        let opened = create_file(&target.join(suffix), executable);
        let out = match opened {
            Ok(out) => out,
            Err(e)
                if e.kind() == io::ErrorKind::AlreadyExists
                    && intact(&target.join(suffix), executable) =>
            {
                return Ok(Payload::Duplicate {
                    dest: target.join(suffix),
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
            Payload::Entry(_) => unreachable!("unopened entry"),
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
                let mut file = hash.unwrap_or_default().finish_base64().replace('/', "_");
                if executable {
                    file.push_str(".exec");
                }
                self.seal(out, executable, &file, &path)?;
            }
        }
        Ok(())
    }

    fn commit(self, store: &Path, target: &Path, disk: &super::registry::Gate) -> Result<String> {
        if self.body.len() >= 32768 {
            if let Some(_permit) = disk.spare() {
                let mid = self.body.len() / 2;
                if let Some(pos) = self.body.as_bytes()[mid..].iter().position(|&b| b == b'\n') {
                    let (left, right) = self.body.split_at(mid + pos + 1);
                    let (base, dest, records) =
                        (store.to_owned(), target.to_owned(), right.to_owned());
                    let linked = std::sync::Arc::new(self.linked);
                    let other = linked.clone();
                    let task = disk.helpers.submit(false, move || {
                        Self::publish_files(&base, &dest, &records, &other)
                    });
                    let local = Self::publish_files(store, target, left, &linked);
                    task.recv().map_err(|_| "publication worker failed")??;
                    local?;
                    return Ok(self.body);
                }
            }
        }
        Self::publish_files(store, target, &self.body, &self.linked)?;
        Ok(self.body)
    }
    fn publish_files(
        store: &Path,
        target: &Path,
        body: &str,
        linked_paths: &std::collections::HashSet<PathBuf>,
    ) -> Result<()> {
        #[cfg(target_os = "linux")]
        let linker = Linker::new(target, store)?;
        for entry in files(body) {
            let (key, suffix) = entry?;
            if linked_paths.contains(suffix) {
                continue;
            }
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
                        publish(&blob, &fs::read(&path)?, Publication::Blob { executable })?;
                    }
                    fs::remove_file(&path)?;
                    fs::hard_link(&blob, &path)?;
                }
                Err(e) => return Err(e.into()),
            }
        }
        Ok(())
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

#[test]
fn transfer_needs_confirmed_http_completion() {
    for finished in [false, true] {
        let (tx, rx) = mpsc::sync_channel(2);
        tx.send(Ok(vec![3, 4])).unwrap();
        if finished {
            tx.send(Ok(Vec::new())).unwrap();
        }
        drop(tx);
        let mut input = Chunks {
            recycle: mpsc::sync_channel(1).0,
            current: io::Cursor::new(vec![1, 2]),
            remaining: rx,
            done: false,
        };
        let mut bytes = Vec::new();
        assert_eq!(input.read_to_end(&mut bytes).is_ok(), finished);
        assert_eq!(bytes, [1, 2, 3, 4]);
    }
}

#[cfg(unix)]
#[test]
fn prelinked_blobs_must_match_archive_bytes() {
    use std::os::unix::fs::MetadataExt;
    let store = std::env::temp_dir().join(format!("lumen-link-{}", std::process::id()));
    fs::create_dir(&store).unwrap();
    let blob = store.join(blob_path(&digest(b"right")));
    fs::create_dir(blob.parent().unwrap()).unwrap();
    for data in [b"right", b"wrong"] {
        publish(&blob, data, Publication::Blob { executable: false }).unwrap();
        let mut tar = Tar {
            blobs: Some(std::sync::Arc::new(Blobs::new(&store, true))),
            #[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
            directory: Some(std::sync::Arc::new(fs::File::open(&store).unwrap())),
            ..Default::default()
        };
        tar.complete(
            &store,
            Entry {
                path: "package/file".into(),
                executable: false,
            },
            b"right",
        )
        .unwrap();
        let dest = store.join("file");
        assert_eq!(fs::read(&dest).unwrap(), b"right");
        assert_eq!(
            fs::metadata(&dest).unwrap().ino() == fs::metadata(&blob).unwrap().ino(),
            data == b"right"
        );
        assert_eq!(fs::read(&blob).unwrap(), data);
        fs::remove_file(dest).unwrap();
        fs::remove_file(&blob).unwrap();
    }
    fs::remove_dir_all(store).unwrap();
}

#[cfg(unix)]
#[test]
fn sealed_modes_and_cache_replacement_preserve_published_links() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let root = env::temp_dir().join(format!("lumen-publish-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let blob = root.join("blob");
    let linked = root.join("linked");
    let record = root.join("record");
    let mut file = create_file(&blob, true).unwrap();
    file.write_all(b"payload").unwrap();
    // Model a restrictive umask without changing it for concurrent tests.
    file.set_permissions(fs::Permissions::from_mode(0o500))
        .unwrap();
    seal_file(&file, true).unwrap();
    drop(file);
    fs::hard_link(&blob, &linked).unwrap();
    let before = fs::metadata(&linked).unwrap().ino();
    publish(&blob, b"payload", Publication::Blob { executable: true }).unwrap();
    assert!(intact(&blob, true));
    assert_eq!(fs::metadata(&blob).unwrap().ino(), before);
    assert_eq!(fs::metadata(&linked).unwrap().nlink(), 2);

    publish(&record, b"first", Publication::CacheRecord).unwrap();
    let mut open = fs::File::open(&record).unwrap();
    publish(&record, b"second", Publication::CacheRecord).unwrap();
    let mut previous = Vec::new();
    open.read_to_end(&mut previous).unwrap();
    assert_eq!(previous, b"first");
    assert_eq!(fs::read(&record).unwrap(), b"second");
    assert!(intact(&record, false));
    fs::remove_dir_all(root).unwrap();
}

#[cfg(unix)]
#[test]
fn cold_index_batches_merge_concurrent_publications() {
    let dir = env::temp_dir().join(format!("lumen-index-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let dest = dir.join("index");
    fs::create_dir(&dest).unwrap();
    let first = IndexBatch::new(dir.join("first")).unwrap();
    let other = IndexBatch::new(dir.join("other")).unwrap();
    first.write("one", b"first").unwrap();
    other.write("two", b"second").unwrap();
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| first.write("shared", b"same").unwrap());
        }
    });
    other.write("shared", b"same").unwrap();
    assert!(dest.read_dir().unwrap().next().is_none());
    first.publish(&dest).unwrap();
    assert!(!first.dir.exists());
    other.publish(&dest).unwrap();
    for (name, data) in [("one", "first"), ("two", "second"), ("shared", "same")] {
        assert!(intact(&dest.join(name), false));
        assert_eq!(fs::read_to_string(dest.join(name)).unwrap(), data);
    }
    fs::remove_dir_all(dir).unwrap();
}
