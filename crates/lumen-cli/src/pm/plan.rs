//! Binary install plan. The lockfile remains authoritative. A cache miss or
//! invalid record sends the installer through the normal resolver.
use super::{registry, store, validate_name, version, Dependencies, Graph, Registry, Result};
use std::{
    collections::BTreeMap,
    fs,
    path::{Component, Path},
};

pub(super) fn key(
    roots: &[Dependencies; 4],
    registry: &Registry,
    path: &str,
    contents: &str,
) -> String {
    let mut hash = lumen_node::Sha512::default();
    hash.update(
        format!(
            "graph-v2 {roots:?} {}/{} {:?} {:?} {path}\n",
            std::env::consts::OS,
            std::env::consts::ARCH,
            registry.base,
            registry.jsr
        )
        .as_bytes(),
    );
    hash.update(contents.as_bytes());
    hash.finish_base64().replace('/', "_")
}

fn put(bytes: &mut Vec<u8>, value: &str) -> Result<()> {
    bytes.extend(u32::try_from(value.len())?.to_le_bytes());
    bytes.extend(value.as_bytes());
    Ok(())
}

fn number(input: &mut &[u8]) -> Result<u32> {
    let (n, rest) = input.split_at_checked(4).ok_or("truncated plan")?;
    *input = rest;
    Ok(u32::from_le_bytes(n.try_into()?))
}

fn text<'a>(input: &mut &'a [u8]) -> Result<&'a str> {
    let n = number(input)? as usize;
    let (s, rest) = input.split_at_checked(n).ok_or("truncated string")?;
    *input = rest;
    Ok(std::str::from_utf8(s)?)
}

fn metadata(path: &Path, buf: &mut Vec<u8>) -> Result<()> {
    let meta = path.symlink_metadata()?;
    buf.extend(meta.len().to_le_bytes());
    buf.extend(
        meta.modified()?
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos()
            .to_le_bytes(),
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        buf.extend(meta.ino().to_le_bytes());
        buf.extend(meta.mode().to_le_bytes());
    }
    Ok(())
}

fn checksum(key: &str, data: &[u8]) -> String {
    let mut hash = lumen_node::Sha512::default();
    hash.update(key.as_bytes());
    hash.update(data);
    hash.finish_base64()
}

// Each block has one common path prefix and at most 128 entries. Small
// packages share a worker queue with blocks from much larger packages.
#[derive(Default)]
pub(super) struct Records(Vec<(String, Vec<u8>)>);

impl Records {
    fn push(&mut self, block: Vec<u8>) {
        self.0.push((checksum("", &block), block));
    }
    pub fn links(base: &Path, dir: &Path, deps: &Dependencies) -> Result<Self> {
        records(base, dir, deps.keys().map(|name| Ok(Path::new(name))))
    }
}

fn records<'a>(
    tree: &Path,
    base: &Path,
    entries: impl Iterator<Item = Result<&'a Path>>,
) -> Result<Records> {
    let mut blocks = Records::default();
    let root = tree.join(base);
    let mut full = root.clone();
    let mut block = Vec::new();
    for (i, entry) in entries.enumerate() {
        if i % 128 == 0 {
            if !block.is_empty() {
                blocks.push(std::mem::take(&mut block));
            }
            put(&mut block, base.to_str().ok_or("invalid path")?)?;
        }
        let entry = entry?;
        put(&mut block, entry.to_str().ok_or("invalid path")?)?;
        full.push(entry);
        metadata(&full, &mut block)?;
        full.clone_from(&root);
    }
    if !block.is_empty() {
        blocks.push(block);
    }
    Ok(blocks)
}

pub(super) fn package(tree: &Path, target: &Path, body: &str) -> Result<Records> {
    records(tree, target, store::entries(body))
}

pub(super) fn write(
    tree: &Path,
    key: &str,
    graph: &Graph,
    packages: &BTreeMap<String, Records>,
    links: &BTreeMap<String, Records>,
) -> Result<()> {
    let mut header = Vec::new();
    header.extend(u32::try_from(graph.packages.len())?.to_le_bytes());
    header.extend(u32::try_from(graph.pins.len())?.to_le_bytes());
    for (name, pin) in &graph.pins {
        put(&mut header, name)?;
        put(&mut header, pin)?;
    }
    let mut payload = Vec::new();
    for (id, pkg) in &graph.packages {
        let files = packages.get(id).ok_or("missing package file records")?;
        let edges = if pkg.deps.is_empty() {
            &[][..]
        } else {
            links
                .get(id)
                .ok_or("missing package link records")?
                .0
                .as_slice()
        };
        for (hash, block) in edges.iter().chain(&files.0) {
            header.extend(u32::try_from(block.len())?.to_le_bytes());
            header.extend(hash.as_bytes());
            payload.push(block);
        }
    }
    // Bind the ordered block digests, sizes, and direct pins to the lock.
    let hash = checksum(key, &header);
    let mut out =
        std::io::BufWriter::with_capacity(128 * 1024, fs::File::create(tree.join("plan"))?);
    use std::io::Write;
    out.write_all(&u32::try_from(header.len())?.to_le_bytes())?;
    out.write_all(&header)?;
    out.write_all(hash.as_bytes())?;
    for block in payload {
        out.write_all(block)?;
    }
    out.flush()?;
    Ok(())
}

fn take<'a>(input: &mut &'a [u8], len: usize) -> Result<&'a [u8]> {
    let (data, rest) = input.split_at_checked(len).ok_or("truncated plan")?;
    *input = rest;
    Ok(data)
}

fn path<'a>(input: &mut &'a [u8]) -> Result<&'a Path> {
    let file = Path::new(text(input)?);
    if file.as_os_str().is_empty() || !file.components().all(|c| matches!(c, Component::Normal(_)))
    {
        return Err("invalid cached path".into());
    }
    Ok(file)
}

pub(super) fn load(tree: &Path, key: &str, workers: usize) -> Result<(usize, Dependencies)> {
    let plan = tree.join("plan");
    #[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
    let mapping = super::linux::Mapping::open(&fs::File::open(&plan)?)?;
    #[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
    let mapped = mapping.as_ref().map(super::linux::Mapping::bytes);
    #[cfg(not(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu")))]
    let mapped: Option<&[u8]> = None;
    let owned;
    let data = match mapped {
        Some(bytes) => bytes,
        None => {
            owned = fs::read(plan)?;
            &owned
        }
    };
    let mut payload = data;
    let size = number(&mut payload)? as usize;
    let mut input = take(&mut payload, size)?;
    if checksum(key, input).as_bytes() != take(&mut payload, 88)? {
        return Err("invalid install plan".into());
    }
    let count = number(&mut input)?;
    let mut pins = Dependencies::new();
    for _ in 0..number(&mut input)? {
        let name = text(&mut input)?;
        let pin = text(&mut input)?;
        validate_name(name)?;
        let (target, v) = registry::parts(name, pin);
        validate_name(target)?;
        if !version::valid(v) {
            return Err("invalid cached version".into());
        }
        pins.insert(name.to_owned(), pin.to_owned());
    }
    let mut blocks = Vec::with_capacity(input.len() / 92);
    while !input.is_empty() {
        let size = number(&mut input)? as usize;
        blocks.push((take(&mut input, 88)?, take(&mut payload, size)?));
    }
    if !payload.is_empty() {
        return Err("unexpected plan data".into());
    }
    // Validate checksums and file metadata together in parallel. Every
    // tracked file is still checked, including edits inside a directory.
    // Avoid launching more threads than there are useful batches.
    let jobs = workers
        .min(data.len().div_ceil(24576))
        .min(blocks.len())
        .max(1);
    let batch = if blocks.len() >= jobs * 16 { 4 } else { 1 };
    #[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
    let root = fs::File::open(tree)?;
    // Shared immutable blocks need no per-job mutex or result collection.
    let next = std::sync::atomic::AtomicUsize::new(0);
    let check = || -> Result<()> {
        let mut buf = Vec::with_capacity(36);
        #[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
        let mut relative = Vec::with_capacity(256);
        #[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
        let mut cached = None;
        loop {
            let first = next.fetch_add(batch, std::sync::atomic::Ordering::Relaxed);
            if first >= blocks.len() {
                break;
            }
            for &(hash, mut block) in &blocks[first..(first + batch).min(blocks.len())] {
                if checksum("", block).as_bytes() != hash {
                    return Err("invalid plan block".into());
                }
                let base = path(&mut block)?;
                #[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
                let (dir, prefix) = {
                    // Resolve a repeated package prefix once for dense blocks.
                    // Small blocks avoid opening an additional descriptor.
                    relative.clear();
                    if block.len() >= 2048 {
                        if !matches!(&cached,Some((path,_)) if *path==base) {
                            cached = Some((base, fs::File::open(tree.join(base))?));
                        }
                        (&cached.as_ref().unwrap().1, 0)
                    } else {
                        relative.extend(base.as_os_str().as_encoded_bytes());
                        relative.push(b'/');
                        (&root, relative.len())
                    }
                };
                #[cfg(not(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu")))]
                let (root, mut full) = {
                    let root = tree.join(base);
                    let full = root.clone();
                    (root, full)
                };
                while !block.is_empty() {
                    let entry = path(&mut block)?;
                    buf.clear();
                    #[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
                    {
                        relative.truncate(prefix);
                        relative.extend(entry.as_os_str().as_encoded_bytes());
                        if relative.contains(&0) {
                            return Err("invalid cached path".into());
                        }
                        relative.push(0);
                        if super::linux::metadata(dir, &relative, &mut buf).is_err() {
                            metadata(&tree.join(base).join(entry), &mut buf)?;
                        }
                    }
                    #[cfg(not(all(
                        target_os = "linux",
                        target_arch = "x86_64",
                        target_env = "gnu"
                    )))]
                    {
                        full.push(entry);
                        metadata(&full, &mut buf)?;
                        full.clone_from(&root);
                    }
                    if buf.as_slice() != take(&mut block, buf.len())? {
                        return Err("changed virtual store".into());
                    }
                }
            }
        }
        Ok(())
    };
    std::thread::scope(|scope| -> Result<()> {
        let handles: Vec<_> = (1..jobs).map(|_| scope.spawn(check)).collect();
        check()?;
        for handle in handles {
            handle.join().map_err(|_| "plan worker failed")??;
        }
        Ok(())
    })?;
    Ok((count as usize, pins))
}
