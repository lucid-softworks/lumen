//! Binary install plan. The lockfile remains authoritative. A cache miss or
//! invalid record sends the installer through the normal resolver.
use super::{registry, store, validate_name, version, Dependencies, Graph, Registry, Result};
use std::{
    collections::BTreeMap,
    fs,
    path::{Component, Path, PathBuf},
};

pub(super) fn key(
    roots: &[Dependencies; 2],
    registry: &Registry,
    path: &str,
    contents: &str,
) -> String {
    let mut hash = lumen_node::Sha512::default();
    hash.update(
        format!(
            "graph-v1 {roots:?} {:?} {:?} {path}\n",
            registry.base, registry.jsr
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

fn record(tree: &Path, path: &Path, data: &mut Vec<u8>) -> Result<()> {
    put(data, path.to_str().ok_or("invalid path")?)?;
    metadata(&tree.join(path), data)
}

// Use the verified index already in memory in the package worker. File
// metadata is final even while other dependency edges are being resolved.
pub(super) fn package(tree: &Path, target: &Path, body: &str) -> Result<Vec<u8>> {
    let mut data = Vec::with_capacity(body.len());
    store::entries(body, |suffix| record(tree, &target.join(suffix), &mut data))?;
    Ok(data)
}

pub(super) fn write(
    tree: &Path,
    key: &str,
    graph: &Graph,
    records: &BTreeMap<String, Vec<u8>>,
) -> Result<()> {
    let mut data = Vec::new();
    data.extend(u32::try_from(graph.packages.len())?.to_le_bytes());
    data.extend(u32::try_from(graph.pins.len())?.to_le_bytes());
    for (name, pin) in &graph.pins {
        put(&mut data, name)?;
        put(&mut data, pin)?;
    }
    for (id, pkg) in &graph.packages {
        let local = PathBuf::from(id.replace('/', "+")).join("node_modules");
        for name in pkg.deps.keys() {
            record(tree, &local.join(name), &mut data)?;
        }
        data.extend_from_slice(records.get(id).ok_or("missing package file records")?);
    }
    data.extend(checksum(key, &data).as_bytes());
    fs::write(tree.join("plan"), data)?;
    Ok(())
}

pub(super) fn load(tree: &Path, key: &str, workers: usize) -> Result<(usize, Dependencies)> {
    let data = fs::read(tree.join("plan"))?;
    let (mut input, hash) = data
        .split_at_checked(data.len().saturating_sub(88))
        .ok_or("invalid plan")?;
    if checksum(key, input).as_bytes() != hash {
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
    // Divide large plans into contiguous groups of metadata reads. A warm
    // install still checks every file and symlink, even when offline.
    const STAT_SIZE: usize = if cfg!(unix) { 36 } else { 24 };
    let mut records = Vec::with_capacity(input.len() / (STAT_SIZE + 48));
    while !input.is_empty() {
        let file = Path::new(text(&mut input)?);
        if !file.components().all(|c| matches!(c, Component::Normal(_))) {
            return Err("invalid cached path".into());
        }
        let (expected, rest) = input
            .split_at_checked(STAT_SIZE)
            .ok_or("truncated metadata")?;
        records.push((file, expected));
        input = rest;
    }
    let threads = workers.min(4).min((records.len() / 160).max(1));
    let size = records.len().div_ceil(threads).max(1);
    let check = |group: &[(&Path, &[u8])]| -> Result<()> {
        let mut path = PathBuf::with_capacity(tree.as_os_str().len() + 128);
        let mut buf = Vec::with_capacity(STAT_SIZE);
        for (file, expected) in group {
            path.clear();
            path.push(tree);
            path.push(file);
            buf.clear();
            metadata(&path, &mut buf)?;
            if buf.as_slice() != *expected {
                return Err("changed virtual store".into());
            }
        }
        Ok(())
    };
    std::thread::scope(|scope| -> Result<()> {
        let mut chunks = records.chunks(size);
        let first = chunks.next().unwrap_or_default();
        let handles: Vec<_> = chunks
            .map(|group| scope.spawn(move || check(group)))
            .collect();
        check(first)?;
        for handle in handles {
            handle
                .join()
                .map_err(|_| "plan validation worker failed")??;
        }
        Ok(())
    })?;
    Ok((count as usize, pins))
}
