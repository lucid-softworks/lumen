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
    fs::create_dir_all(store.join("index"))?;
    Ok(store)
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

fn link(store: &Path, target: &Path, body: &str, verify: bool) -> Result<()> {
    for entry in files(body) {
        let (key, suffix) = entry?;
        let source = store.join(&key[..2]).join(key);
        if verify
            && (!intact(&source, key.ends_with(".exec"))
                || digest(&fs::read(&source)?) != key.strip_suffix(".exec").unwrap_or(key))
        {
            return Err("damaged store entry".into());
        }
        let dest = target.join(suffix);
        let parent = dest.parent().unwrap();
        if !parent.is_dir() {
            fs::create_dir_all(parent)?;
        }
        fs::hard_link(&source, &dest).map_err(|e| {
            format!(
                "cannot hard-link {dest:?}: {e}. Set LUMEN_STORE_DIR on the project's filesystem"
            )
        })?;
    }
    if !target.join("package.json").is_file() {
        return Err("missing package.json in archive".into());
    }
    Ok(())
}

pub(super) fn install(
    store: &Path,
    client: &lumen_web::RegistryClient,
    pkg: &Package,
    target: &Path,
    offline: bool,
) -> Result<()> {
    let archive = key(&pkg.integrity)?;
    if let Ok(body) = index(store, &archive) {
        if link(store, target, &body, true).is_ok() {
            return Ok(());
        }
        // A damaged entry may have left partial links in the staging tree.
        if target.exists() {
            fs::remove_dir_all(target)?;
        }
    }
    let path = store.join(format!("{archive}.tgz"));
    let bytes = match fs::read(&path) {
        Ok(data) if digest(&data) == archive => data,
        _ if offline => return Err("offline cache miss".into()),
        _ => {
            let data = client.get(&pkg.tarball, "*/*")?;
            if digest(&data) != archive {
                return Err("integrity mismatch".into());
            }
            publish(&path, &data, false)?;
            data
        }
    };
    let tar = lumen_host::deflate::gzip_decompress_limited(&bytes, 512 << 20)?;
    let body = unpack(store, &tar)?;
    link(store, target, &body, false)?;
    let checksum = digest(format!("{archive}\n{body}").as_bytes());
    publish(
        &store.join("index").join(archive),
        format!("{checksum}\n{body}").as_bytes(),
        false,
    )
}

// Verify installed files using metadata only. An altered or missing file
// invalidates the fast path and forces a verified relink.
pub(super) fn stamp(store: &Path, pkg: &Package, target: &Path, bytes: &mut Vec<u8>) -> Result<()> {
    let body = index(store, &key(&pkg.integrity)?)?;
    for entry in files(&body) {
        let (_, suffix) = entry?;
        let meta = target.join(suffix).symlink_metadata()?;
        if !meta.is_file() {
            return Err("expected an installed file".into());
        }
        bytes.extend(meta.len().to_le_bytes());
        bytes.extend(
            meta.modified()?
                .duration_since(std::time::UNIX_EPOCH)?
                .as_nanos()
                .to_le_bytes(),
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            bytes.extend(meta.ino().to_le_bytes());
            bytes.extend(meta.mode().to_le_bytes());
        }
    }
    Ok(())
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
    if tail.as_os_str().is_empty()
        || !tail
            .components()
            .all(|c| matches!(c,Component::Normal(s) if !s.eq_ignore_ascii_case("node_modules")))
    {
        return Err("unsafe archive path".into());
    }
    Ok((root, tail))
}

fn unpack(store: &Path, mut tar: &[u8]) -> Result<String> {
    let mut body = String::new();
    let mut root = None;
    let mut long_path = None;
    while !tar.is_empty() {
        let header = tar.get(..512).ok_or("truncated tar header")?;
        if header.iter().all(|&b| b == 0) {
            break;
        }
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
        let size = octal(&header[124..136])?;
        tar = &tar[512..];
        let data = tar.get(..size).ok_or("truncated tar body")?;
        tar = tar
            .get(size.next_multiple_of(512)..)
            .ok_or("truncated tar padding")?;
        match header[156] {
            b'L' => {
                long_path = Some(field(data)?.to_owned());
                continue;
            }
            b'x' => {
                for line in std::str::from_utf8(data)?.lines() {
                    if let Some((_, value)) = line.split_once(" path=") {
                        long_path = Some(value.to_owned());
                    }
                }
                continue;
            }
            b'5' => {
                long_path = None;
                continue;
            }
            0 | b'0' => (),
            _ => return Err("unsupported archive entry".into()),
        }
        let name = field(&header[..100])?;
        let prefix = field(&header[345..500])?;
        let path = long_path.take().unwrap_or_else(|| {
            if prefix.is_empty() {
                name.into()
            } else {
                format!("{prefix}/{name}")
            }
        });
        let (first, _) = relative(Path::new(&path))?;
        if root.get_or_insert_with(|| first.to_owned()) != first {
            return Err("multiple archive roots".into());
        }
        if path.contains(['\n', '\r', '\t', '\0']) {
            return Err("unsafe archive filename".into());
        }
        let executable = octal(&header[100..108])? & 0o111 != 0;
        let mut file = digest(data);
        if executable {
            file.push_str(".exec");
        }
        let source = store.join(&file[..2]).join(&file);
        fs::create_dir_all(source.parent().unwrap())?;
        if !intact(&source, executable) || fs::read(&source)? != data {
            publish(&source, data, executable)?;
        }
        body.push_str(&file);
        body.push('\t');
        body.push_str(&path);
        body.push('\n');
    }
    Ok(body)
}

#[test]
fn archive_paths_stay_inside_one_package_root() {
    for (path, accepted) in [
        ("fixture/package.json", true),
        ("fixture/../outside", false),
        ("fixture/node_modules/other", false),
        ("/absolute/package.json", false),
    ] {
        assert_eq!(relative(Path::new(path)).is_ok(), accepted);
    }
}
