//! Cache verified archives for offline use. Each distinct file body is stored
//! once, with separate inodes for executables and ordinary files.
use super::{Dependencies, Dist, Lock, Registry};
use anyhow::{ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use flate2::read::GzDecoder;
use serde_json::Value;
use sha2::{Digest, Sha512};
use std::{
    env, fs,
    io::{Read, Write},
    path::{Component, Path, PathBuf},
};
use tempfile::NamedTempFile;

fn store_path() -> Result<PathBuf> {
    if let Some(path) = env::var_os("LUMEN_STORE_DIR") {
        return Ok(path.into());
    }
    Ok(
        PathBuf::from(env::var_os("HOME").context("set HOME or LUMEN_STORE_DIR")?)
            .join(".lumen/store/v1"),
    )
}

fn publish(path: &Path, bytes: &[u8], executable: bool) -> Result<()> {
    let mut file = NamedTempFile::new_in(path.parent().unwrap())?;
    file.write_all(bytes)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.as_file()
            .set_permissions(fs::Permissions::from_mode(if executable {
                0o555
            } else {
                0o444
            }))?;
    }
    file.persist(path)?;
    Ok(())
}

fn archive(store: &Path, registry: &Registry, dist: &Dist) -> Result<Vec<u8>> {
    let digest = STANDARD.decode(
        dist.integrity
            .strip_prefix("sha512-")
            .context("expected SHA-512 integrity")?,
    )?;
    ensure!(digest.len() == 64, "invalid SHA-512 integrity");
    let path = store.join(format!(
        "{}.tgz",
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(&digest)
    ));
    if let Ok(bytes) = fs::read(&path) {
        if Sha512::digest(&bytes)[..] == digest {
            return Ok(bytes);
        }
    }
    let bytes = registry.get(&dist.tarball)?;
    ensure!(
        Sha512::digest(&bytes)[..] == digest,
        "integrity mismatch for {}",
        dist.tarball
    );
    publish(&path, &bytes, false)?;
    Ok(bytes)
}

fn unpack(store: &Path, target: &Path, bytes: &[u8]) -> Result<()> {
    let mut archive = tar::Archive::new(GzDecoder::new(bytes));
    let mut root = None;
    let mut remaining = 512_u64 << 20;
    for entry in archive.entries()? {
        let mut entry = entry?;
        if entry.header().entry_type().is_dir() {
            continue;
        }
        ensure!(
            entry.header().entry_type().is_file(),
            "unsupported archive entry"
        );
        let path = entry.path()?;
        // npm strips a single directory, usually "package". Some @types
        // archives use the unscoped package name instead.
        let mut parts = path.components();
        let Some(Component::Normal(first)) = parts.next() else {
            anyhow::bail!("unsafe archive path {path:?}");
        };
        ensure!(
            root.get_or_insert_with(|| first.to_owned()) == first,
            "multiple archive roots"
        );
        let relative = parts.as_path();
        let safe = !relative.as_os_str().is_empty() && relative.components().all(|c| {
            matches!(c, Component::Normal(part) if !part.eq_ignore_ascii_case("node_modules"))
        });
        ensure!(safe, "unsafe archive path {path:?}");
        let dest = target.join(relative);
        remaining = remaining
            .checked_sub(entry.size())
            .context("package exceeds 512 MiB")?;
        let executable = entry.header().mode()? & 0o111 != 0;
        let mut data = Vec::new();
        entry.read_to_end(&mut data)?;
        let hash = format!("{:x}", Sha512::digest(&data));
        let source = store.join(&hash[..2]).join(if executable {
            format!("{hash}.exec")
        } else {
            hash
        });
        fs::create_dir_all(source.parent().unwrap())?;
        // Replace a damaged inode atomically, leaving existing projects untouched.
        if !fs::symlink_metadata(&source).is_ok_and(|m| m.is_file()) || fs::read(&source)? != data {
            publish(&source, &data, executable)?;
        }
        fs::create_dir_all(dest.parent().unwrap())?;
        fs::hard_link(&source, &dest).with_context(|| {
            format!("cannot hard-link {dest:?}. Set LUMEN_STORE_DIR on the project's filesystem")
        })?;
    }
    ensure!(
        target.join("package.json").is_file(),
        "missing package.json in archive"
    );
    Ok(())
}

fn links(lock: &Lock, modules: &Path, deps: &Dependencies, store: &Path) -> Result<()> {
    for (name, spec) in deps {
        let dest = modules.join(name);
        fs::create_dir_all(dest.parent().unwrap())?;
        let prefix = if name.starts_with('@') {
            Path::new("..")
        } else {
            Path::new("")
        };
        let target = prefix
            .join(store)
            .join(lock.directory(name, spec))
            .join("node_modules")
            .join(name);
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, dest)?;
        #[cfg(windows)]
        std::os::windows::fs::symlink_dir(target, dest)?;
    }
    Ok(())
}

pub(super) fn install(
    registry: &Registry,
    lock: &Lock,
    manifest: Option<Value>,
    write_lock: bool,
) -> Result<()> {
    let modules = Path::new("node_modules");
    if let Ok(meta) = modules.symlink_metadata() {
        ensure!(
            meta.is_dir()
                && (modules.join(".lumen/installed").is_file()
                    || fs::read_dir(modules)?.next().is_none()),
            "unmanaged node_modules. Move it aside before installing"
        );
    }
    let store = store_path()?;
    fs::create_dir_all(&store)?;
    let stage = tempfile::Builder::new().prefix(".lumen-").tempdir_in(".")?;
    let tree = stage.path().join("node_modules");
    let virtual_store = tree.join(".lumen");
    fs::create_dir_all(&virtual_store)?;
    for (id, pkg) in &lock.packages {
        let (name, _) = id.rsplit_once('@').unwrap();
        let local = virtual_store
            .join(id.replace('/', "+"))
            .join("node_modules");
        let bytes =
            archive(&store, registry, &pkg.dist).with_context(|| format!("fetching {id}"))?;
        unpack(&store, &local.join(name), &bytes).with_context(|| format!("installing {id}"))?;
        links(lock, &local, &pkg.dependencies, Path::new("../.."))?;
    }
    links(lock, &tree, &lock.roots, Path::new(".lumen"))?;
    fs::write(virtual_store.join("installed"), "v1\n")?;
    let mut entries = vec!["node_modules"];
    if write_lock {
        fs::write(
            stage.path().join("lumen.lock"),
            format!("{}\n", serde_json::to_string_pretty(lock)?),
        )?;
        entries.push("lumen.lock");
    }
    if let Some(json) = manifest {
        fs::write(stage.path().join("package.json"), format!("{json:#}\n"))?;
        entries.push("package.json");
    }
    replace(stage.path(), &entries)
}

// Keep the previous installation until every replacement has succeeded.
fn replace(stage: &Path, entries: &[&str]) -> Result<()> {
    let backup = stage.join("previous");
    fs::create_dir(&backup)?;
    let mut moves = Vec::new();
    for name in entries {
        let dest = Path::new(name);
        for (from, to) in [
            (dest.to_owned(), backup.join(name)),
            (stage.join(name), dest.to_owned()),
        ] {
            if from == dest && !from.exists() {
                continue;
            }
            if let Err(error) = fs::rename(&from, &to) {
                for (src, dst) in moves.into_iter().rev() {
                    fs::rename(dst, src)?;
                }
                return Err(error.into());
            }
            moves.push((from, to));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{write::GzEncoder, Compression};

    #[test]
    fn archive_paths_stay_inside_one_package_root() {
        for (path, accepted) in [
            ("fixture/package.json", true),
            ("fixture/../outside", false),
            ("fixture/node_modules/other", false),
            ("/absolute/package.json", false),
        ] {
            let temp = tempfile::tempdir().unwrap();
            let mut tar = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
            let mut header = tar::Header::new_gnu();
            // Write raw bytes so the fixture builder doesn't reject traversal first.
            header.as_mut_bytes()[..path.len()].copy_from_slice(path.as_bytes());
            header.set_mode(0o644);
            header.set_size(2);
            header.set_cksum();
            tar.append(&header, &b"{}"[..]).unwrap();
            let bytes = tar.into_inner().unwrap().finish().unwrap();
            let target = temp.path().join("pkg");
            let result = unpack(temp.path(), &target, &bytes);
            assert_eq!(result.is_ok(), accepted, "{path}: {result:?}");
            assert!(!temp.path().join("outside").exists());
            assert!(!target.join("node_modules").exists());
        }
    }
}
