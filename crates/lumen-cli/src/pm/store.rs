//! Content-addressed hard-link store and restricted npm tar reader.
use lumen_node::sha512_base64;
use std::{
    env, fs,
    io::{self, Write},
    path::{Component, Path},
    sync::atomic::{AtomicU64, Ordering},
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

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
        fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    Ok(result?)
}

pub(super) fn install(url: &str, integrity: &str, target: &Path, offline: bool) -> Result<()> {
    let store = match env::var_os("LUMEN_STORE_DIR") {
        Some(dir) => dir.into(),
        None => std::path::PathBuf::from(env::var_os("HOME").ok_or("set HOME or LUMEN_STORE_DIR")?)
            .join(".lumen/store/v1"),
    };
    fs::create_dir_all(&store)?;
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
    let path = store.join(format!("{}.tgz", hash.replace('/', "_")));
    let bytes = match fs::read(&path) {
        Ok(bytes) if sha512_base64(&bytes) == hash => bytes,
        _ if offline => return Err("offline cache miss".into()),
        _ => {
            let bytes = lumen_web::get_no_redirect(url, "*/*")?;
            if sha512_base64(&bytes) != hash {
                return Err("integrity mismatch".into());
            }
            publish(&path, &bytes, false)?;
            bytes
        }
    };
    let tar = lumen_host::deflate::gzip_decompress_limited(&bytes, 512 << 20)?;
    unpack(&store, target, &tar)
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

fn unpack(store: &Path, target: &Path, mut tar: &[u8]) -> Result<()> {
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
        let (first, suffix) = relative(Path::new(&path))?;
        if root.get_or_insert_with(|| first.to_owned()) != first {
            return Err("multiple archive roots".into());
        }
        let dest = target.join(suffix);
        let executable = octal(&header[100..108])? & 0o111 != 0;
        let hash = sha512_base64(data).replace('/', "_");
        let source = store.join(&hash[..2]).join(if executable {
            format!("{hash}.exec")
        } else {
            hash
        });
        fs::create_dir_all(source.parent().unwrap())?;
        if !source.symlink_metadata().is_ok_and(|m| m.is_file()) || fs::read(&source)? != data {
            publish(&source, data, executable)?;
        }
        fs::create_dir_all(dest.parent().unwrap())?;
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
