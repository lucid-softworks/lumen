//! Binary install plan. The lockfile remains authoritative. A cache miss or
//! invalid record sends the installer through the normal resolver.
use super::{registry, store, validate_name, version, Dependencies, Graph, Registry, Result};
use std::{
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

pub(super) fn write(store: &Path, tree: &Path, key: &str, graph: &Graph) -> Result<()> {
    let mut data = Vec::new();
    data.extend(u32::try_from(graph.packages.len())?.to_le_bytes());
    data.extend(u32::try_from(graph.pins.len())?.to_le_bytes());
    for (name, pin) in &graph.pins {
        put(&mut data, name)?;
        put(&mut data, pin)?;
    }
    let mut record = |path: &Path| {
        put(&mut data, path.to_str().ok_or("invalid path")?)?;
        metadata(&tree.join(path), &mut data)
    };
    for (id, pkg) in &graph.packages {
        let local = PathBuf::from(id.replace('/', "+")).join("node_modules");
        for name in pkg.deps.keys() {
            record(&local.join(name))?;
        }
        let target = local.join(id.rsplit_once('@').unwrap().0);
        store::entries(store, pkg, |suffix| record(&target.join(suffix)))?;
    }
    data.extend(checksum(key, &data).as_bytes());
    fs::write(tree.join("plan"), data)?;
    Ok(())
}

pub(super) fn load(tree: &Path, key: &str) -> Result<(usize, Dependencies)> {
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
    let mut path = tree.to_path_buf();
    let mut buf = Vec::new();
    while !input.is_empty() {
        let file = Path::new(text(&mut input)?);
        if !file.components().all(|c| matches!(c, Component::Normal(_))) {
            return Err("invalid cached path".into());
        }
        path.clear();
        path.push(tree);
        path.push(file);
        buf.clear();
        metadata(&path, &mut buf)?;
        input = input
            .strip_prefix(buf.as_slice())
            .ok_or("changed virtual store")?;
    }
    Ok((count as usize, pins))
}
