//! Default executable layout: unchanged launcher | image | length | checksum | magic.
mod link;
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::PathBuf;

const MAGIC: &[u8; 16] = b"LUMEN-AOT-v0002!";
const FOOTER: usize = 32;
pub const USAGE: &str =
    "lumen-cli build <entry>... [-o|--outfile <path>]  Bundle JavaScript and TypeScript into one file
       lumen-cli compile <entry> [-o|--outfile <path>]  Build a standalone executable (experimental)
       lumen-cli build --compile <entry> [--native] [--target <triple>] [--outfile <path>]";

fn launcher() -> io::Result<File> {
    #[cfg(target_os = "linux")]
    return File::open("/proc/self/exe");
    #[cfg(not(target_os = "linux"))]
    File::open(std::env::current_exe()?)
}

// Accidental damage detection only. The image is part of the trusted executable.
fn checksum(bytes: &[u8]) -> u64 {
    use std::hash::{DefaultHasher, Hasher};
    let mut hasher = DefaultHasher::new();
    hasher.write(bytes);
    hasher.finish()
}

pub fn embedded() -> io::Result<Option<Vec<u8>>> {
    let mut file = launcher()?;
    let end = file.seek(SeekFrom::End(-(FOOTER as i64)))?;
    let mut footer = [0; FOOTER];
    file.read_exact(&mut footer)?;
    if &footer[16..] != MAGIC {
        return Ok(None);
    }
    let invalid = || io::Error::new(io::ErrorKind::InvalidData, "invalid standalone image");
    let len = u64::from_le_bytes(footer[..8].try_into().unwrap());
    let start = end.checked_sub(len).ok_or_else(invalid)?;
    file.seek(SeekFrom::Start(start))?;
    let mut image = vec![0; usize::try_from(len).map_err(|_| invalid())?];
    file.read_exact(&mut image)?;
    if checksum(&image).to_le_bytes() != footer[8..16] {
        return Err(invalid());
    }
    Ok(Some(image))
}

// A separate value must not swallow the next flag. Attached values can be literal
// dash-prefixed names, such as `--outfile=--app`.
fn option_value(flag: &str, value: Option<String>, attached: bool) -> Result<String, String> {
    value
        .filter(|value| !value.is_empty() && (attached || value == "-" || !value.starts_with('-')))
        .ok_or_else(|| format!("{flag} requires a value"))
}

pub fn build(mut args: impl Iterator<Item = String>, standalone: bool) -> Result<(), String> {
    let mut output = None;
    let mut entries = Vec::new();
    let mut compile = false;
    let mut native = false;
    let mut target = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                println!("usage: {USAGE}");
                return Ok(());
            }
            "--compile" if !compile && !standalone => compile = true,
            "--native" if !native => native = true,
            "--target" if target.is_none() => {
                target = Some(option_value(&arg, args.next(), false)?);
            }
            _ if arg.starts_with("--target=") && target.is_none() => {
                target = Some(option_value("--target", Some(arg[9..].into()), true)?);
            }
            "--outfile" | "-o" if output.is_none() => {
                output = Some(option_value(&arg, args.next(), false)?);
            }
            _ if arg.starts_with("--outfile=") && output.is_none() => {
                output = Some(option_value("--outfile", Some(arg[10..].into()), true)?);
            }
            _ if !arg.starts_with('-') => entries.push(arg),
            _ => return Err(USAGE.into()),
        }
    }
    if entries.is_empty() || (!compile && (native || target.is_some())) {
        return Err(USAGE.into());
    }
    if !compile && !standalone {
        let js = lumen_runtime::bundle(&entries)?;
        return match output.as_deref() {
            None | Some("-") => io::stdout()
                .lock()
                .write_all(js.as_bytes())
                .map_err(|e| e.to_string()),
            Some(path) => {
                let mut file = File::create_new(path).map_err(|e| format!("{path}: {e}"))?;
                file.write_all(js.as_bytes()).map_err(|e| {
                    drop(file);
                    let _ = fs::remove_file(path);
                    format!("{path}: {e}")
                })
            }
        };
    }
    let [entry] = entries.as_slice() else {
        return Err(USAGE.into());
    };
    let target = target.as_deref();
    if let Some(triple) = target {
        link::validate(triple)?;
    }
    let path = fs::canonicalize(entry).map_err(|e| format!("{entry}: {e}"))?;
    let output = match output {
        Some(name) => PathBuf::from(name),
        None => {
            let mut name = path.file_stem().ok_or(USAGE)?.to_owned();
            name.push(link::suffix(target));
            PathBuf::from(name)
        }
    };
    let path = path.to_str().ok_or("non-UTF-8 entry path")?;
    if output.exists() {
        return Err(format!("{} already exists", output.display()));
    }
    if standalone {
        let js = lumen_runtime::bundle(&entries)?;
        let image = lumen_host::Engine::new().compile_aot(path, &js, false, false)?;
        #[cfg(target_os = "macos")]
        if clone_executable(&output, &image).is_ok() {
            return Ok(());
        }
        return write_executable(&output, &image).map_err(|e| format!("{}: {e}", output.display()));
    }
    let esm = super::is_esm_entry(path);
    let mut runtime = super::start_runtime(None);
    if native {
        let (rust, image) = runtime
            .compile_native(path, esm)
            .map_err(|e| format!("cannot compile whole program: {e}"))?;
        return link::build(&output, target, &rust, image.as_deref());
    }
    let image = runtime.compile_aot(path, esm, target.is_some())?;
    if target.is_some() {
        return link::build(&output, target, link::RUN_IMAGE, Some(&image));
    }
    write_executable(&output, &image).map_err(|e| format!("{}: {e}", output.display()))
}

// On APFS std::fs::copy can clone the launcher if the destination does
// not exist. Stage privately beside the destination, then publish with
// a no-replace hard link. Filesystems without links use create_new below.
#[cfg(target_os = "macos")]
fn clone_executable(path: &std::path::Path, image: &[u8]) -> io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    let stage = path.with_file_name(format!(".lumen-compile-{}", std::process::id()));
    fs::DirBuilder::new().mode(0o700).create(&stage)?;
    let temp = stage.join("app");
    let result = (|| {
        fs::copy(std::env::current_exe()?, &temp)?;
        fs::set_permissions(&temp, fs::Permissions::from_mode(0o700))?;
        let mut file = fs::OpenOptions::new().append(true).open(&temp)?;
        append_image(&mut file, image)?;
        file.sync_all()?;
        drop(file);
        fs::hard_link(&temp, path)
    })();
    let _ = fs::remove_file(temp);
    let _ = fs::remove_dir(stage);
    result
}

fn append_image(file: &mut File, image: &[u8]) -> io::Result<()> {
    file.write_all(image)?;
    file.write_all(&(image.len() as u64).to_le_bytes())?;
    file.write_all(&checksum(image).to_le_bytes())?;
    file.write_all(MAGIC)
}

fn write_executable(path: &std::path::Path, image: &[u8]) -> io::Result<()> {
    publish(path, launcher()?, Some(image))
}

fn publish(path: &std::path::Path, mut source: File, image: Option<&[u8]>) -> io::Result<()> {
    let mut file = File::create_new(path)?;
    let result = (|| {
        io::copy(&mut source, &mut file)?;
        if let Some(image) = image {
            append_image(&mut file, image)?;
        }
        file.sync_all()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = file.metadata()?.permissions().mode();
            file.set_permissions(fs::Permissions::from_mode(mode | ((mode & 0o444) >> 2)))?;
        }
        Ok(())
    })();
    if result.is_err() {
        drop(file);
        let _ = fs::remove_file(path);
    }
    result
}
