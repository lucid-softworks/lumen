//! Optional source-validated parse cache. A miss or unreadable/corrupt entry always parses
//! the original source. Entries contain ASTs, activation flags and optional verified VM instructions.
//! Machine code and live values never cross the disk boundary.
use crate::{ast::Stmt, diagnostics::Locations, parser::ParseError};
use std::{
    collections::hash_map::DefaultHasher,
    hash::{Hash, Hasher},
    io::{Read, Write},
    path::{Path, PathBuf},
};

#[cfg(lumen_reflink)]
pub(crate) mod mapping;
mod parallel;

const MAGIC: &[u8; 8] = b"LUMAST05";
pub(crate) const MAX_ENTRY: usize = 64 * 1024 * 1024;

fn hash(value: impl Hash) -> u64 {
    let mut hash = DefaultHasher::new();
    value.hash(&mut hash);
    hash.finish()
}

pub(crate) struct CompileCache {
    directory: PathBuf,
    // At most one extra lease per engine, for small/medium entries only.
    #[cfg(lumen_reflink)]
    recent: std::cell::RefCell<Option<std::rc::Rc<mapping::Mapping>>>,
}
impl CompileCache {
    pub(crate) fn new(root: &Path) -> std::io::Result<Self> {
        let directory = root.join(format!(
            "lumen-{}-{}-{}",
            env!("LUMEN_PARSE_CACHE_BUILD_ID"),
            std::env::consts::ARCH,
            std::env::consts::OS
        ));
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(&directory)?;
        let directory = std::fs::canonicalize(directory)?;
        let metadata = std::fs::metadata(&directory)?;
        if !private(&metadata) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "compile cache directory must be private to its owner",
            ));
        }
        // Detect unwritable directories now, so enableCompileCache reports FAILED honestly.
        let probe = directory.join(format!("probe-{}-{}", std::process::id(), unique()));
        let file = private_create(&probe)?;
        drop(file);
        std::fs::remove_file(probe)?;
        Ok(Self {
            directory,
            #[cfg(lumen_reflink)]
            recent: Default::default(),
        })
    }
    pub(crate) fn directory(&self) -> &Path {
        &self.directory
    }
    fn path(&self, source: &str, module: bool) -> PathBuf {
        self.directory
            .join(format!("{:016x}.ast", hash((source, module))))
    }
    pub(crate) fn parse(&self, source: &str, module: bool) -> Result<Vec<Stmt>, ParseError> {
        let path = self.path(source, module);
        if let Some(body) = self.read(&path, source, module) {
            return Ok(body);
        }
        if !module {
            if let Some(body) = self.build_bundle(&path, source, None) {
                return Ok(body);
            }
        }
        let body = parse(source, module)?;
        self.write(&path, source, module, &body, None);
        Ok(body)
    }
    fn read(&self, path: &Path, source: &str, module: bool) -> Option<Vec<Stmt>> {
        self.read_entry(path, source, module, None)
    }
    fn read_entry(
        &self,
        path: &Path,
        source: &str,
        module: bool,
        locations: Option<&mut Locations>,
    ) -> Option<Vec<Stmt>> {
        let mut file = open_entry(path)?;
        let metadata = file.metadata().ok()?;
        if !metadata.is_file() || !private(&metadata) || metadata.len() > MAX_ENTRY as u64 {
            return None;
        }
        let mut header = [0; 25];
        file.read_exact(&mut header).ok()?;
        if &header[..8] != MAGIC || header[8] != entry_kind(module, locations.is_some()) {
            return None;
        }
        let source_len = u64::from_le_bytes(header[9..17].try_into().ok()?);
        if source_len != source.len() as u64 {
            return None;
        }
        let checksum = u64::from_le_bytes(header[17..].try_into().ok()?);
        let payload_len = (metadata.len() as usize)
            .checked_sub(header.len())?
            .checked_sub(source.len())?;
        #[cfg(lumen_reflink)]
        {
            use crate::snapshot::{decode_cache, Bytes};
            use std::rc::Rc;
            let start = header.len() + source.len();
            let end = locations.as_ref().map(|loc| loc.file.end);
            // Always open and check permissions, identity, header and the full source.
            // Only reuse validated offsets on the same immutable clone.
            let matches = |map: &mapping::Mapping| {
                map[..header.len()] == header && &map[header.len()..start] == source.as_bytes()
            };
            if let Some(map) = self
                .recent
                .borrow()
                .as_ref()
                .filter(|m| m.unchanged(&metadata) && m.file_end == end && matches(m))
            {
                return decode_cache(Bytes::Mapped(map.clone(), start), source, locations).ok();
            }
            if let Some(map) = mapping::Mapping::open(&self.directory, &file, &metadata, end) {
                // In-place edits may have raced the initial read_exact.
                if !matches(&map) || hash(&map[start..]) != checksum {
                    return None;
                }
                let map = Rc::new(map);
                let body =
                    decode_cache(Bytes::Mapped(map.clone(), start), source, locations).ok()?;
                if map.len() <= 4 * 1024 * 1024 && map.bodies.borrow().capacity() <= 65536 {
                    self.recent.replace(Some(map));
                }
                return Some(body);
            }
        }
        // Compare every source byte without allocating another whole-file buffer.
        let mut scratch = [0; 16384];
        for chunk in source.as_bytes().chunks(scratch.len()) {
            let buf = &mut scratch[..chunk.len()];
            file.read_exact(buf).ok()?;
            if buf != chunk {
                return None;
            }
        }
        let mut payload = Vec::with_capacity(payload_len + 1);
        file.take(payload_len as u64 + 1)
            .read_to_end(&mut payload)
            .ok()?;
        if payload.len() != payload_len || hash(&payload[..]) != checksum {
            return None;
        }
        crate::snapshot::decode_cache(
            crate::snapshot::Bytes::Plain(std::borrow::Cow::Owned(payload)),
            source,
            locations,
        )
        .ok()
    }
    fn write(
        &self,
        path: &Path,
        source: &str,
        module: bool,
        body: &[Stmt],
        locations: Option<&Locations>,
    ) {
        if source.len() > MAX_ENTRY / 4 {
            return;
        }
        let limit = MAX_ENTRY - 25 - source.len();
        let Some(payload) = crate::snapshot::encode_cache(body, limit, locations, source) else {
            return;
        };
        self.publish(path, source, module, locations.is_some(), &payload);
    }

    fn publish(&self, path: &Path, source: &str, module: bool, located: bool, payload: &[u8]) {
        // Exclusive private temp files plus rename avoid truncated entries and following a
        // pre-existing cache-file symlink on writes; readers retain the opened inode.
        let temp = self
            .directory
            .join(format!("entry-{}-{}.tmp", std::process::id(), unique()));
        let result = (|| -> std::io::Result<()> {
            let mut file = private_create(&temp)?;
            let mut header = [0; 25];
            header[..8].copy_from_slice(MAGIC);
            header[8] = entry_kind(module, located);
            header[9..17].copy_from_slice(&(source.len() as u64).to_le_bytes());
            header[17..].copy_from_slice(&hash(payload).to_le_bytes());
            file.write_all(&header)?;
            file.write_all(source.as_bytes())?;
            file.write_all(payload)?;
            drop(file);
            std::fs::rename(&temp, path)
        })();
        if result.is_err() {
            let _ = std::fs::remove_file(temp);
        }
    }
}

fn entry_kind(module: bool, located: bool) -> u8 {
    u8::from(module) | (u8::from(located) << 1)
}

/// CommonJS wrappers use the script grammar. Modules also need the line
/// numbers used by the JS-visible module stack.
pub(crate) fn parse_file(
    cache: Option<&CompileCache>,
    source: &str,
    locations: &mut Locations,
    module_lines: Option<&mut Vec<u32>>,
) -> Result<Vec<Stmt>, ParseError> {
    let module = module_lines.is_some();
    let entry = cache.map(|cache| (cache, cache.path(source, module).with_extension("file.ast")));
    if let Some((cache, path)) = &entry {
        if let Some(body) = cache.read_entry(path, source, module, Some(locations)) {
            if let Some(lines) = module_lines {
                lines.extend(
                    locations
                        .offsets
                        .iter()
                        .map(|&offset| locations.file.line(offset) as u32),
                );
            }
            return Ok(body);
        }
        if !module {
            if let Some(body) = cache.build_bundle(path, source, Some(locations)) {
                return Ok(body);
            }
        }
    }
    let body = match module_lines {
        Some(lines) => crate::parser::parse_module_with_lines(source, Some(lines), Some(locations)),
        None => crate::parser::parse_script_with_locations(
            source,
            false,
            false,
            false,
            &[],
            Some(locations),
        ),
    }?;
    if let Some((cache, path)) = entry {
        cache.write(&path, source, module, &body, Some(locations));
    }
    Ok(body)
}

fn unique() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}
// On the common Linux and Apple targets, reject symlinks atomically and
// avoid blocking on FIFOs. Elsewhere do a best-effort preflight check.
// The caller validates the opened handle on every platform.
pub(crate) fn open_entry(path: &Path) -> Option<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(all(
        target_os = "linux",
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))]
    {
        // Linux arm64 uses the AArch32-compatible fcntl flag layout.
        // On that ABI 1 << 17 is O_LARGEFILE, not O_NOFOLLOW.
        const O_NOFOLLOW: i32 = if cfg!(target_arch = "aarch64") {
            1 << 15
        } else {
            1 << 17
        };
        const O_NONBLOCK: i32 = 1 << 11;
        std::os::unix::fs::OpenOptionsExt::custom_flags(&mut options, O_NOFOLLOW | O_NONBLOCK);
    }
    #[cfg(target_vendor = "apple")]
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut options, 0x100 | 0x4); // O_NOFOLLOW | O_NONBLOCK
    #[cfg(not(any(
        all(
            target_os = "linux",
            any(target_arch = "aarch64", target_arch = "x86_64")
        ),
        target_vendor = "apple"
    )))]
    if !path.symlink_metadata().ok()?.is_file() {
        return None;
    }
    options.open(path).ok()
}

fn private_create(path: &Path) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}
fn private(metadata: &std::fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        unsafe extern "C" {
            fn geteuid() -> u32;
        }
        metadata.uid() == unsafe { geteuid() } && metadata.mode() & 0o077 == 0
    }
    #[cfg(not(unix))]
    {
        let _ = metadata;
        true
    }
}

pub(crate) fn parse(source: &str, module: bool) -> Result<Vec<Stmt>, ParseError> {
    if module {
        crate::parser::parse_module(source)
    } else {
        crate::parser::parse_script(source, false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Directory(PathBuf);
    impl Directory {
        fn new() -> Self {
            Self(std::env::temp_dir().join(format!(
                "lumen-cache-test-{}-{}",
                std::process::id(),
                unique()
            )))
        }
    }
    impl Drop for Directory {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn cached_programs_preserve_execution_and_function_source() {
        let root = Directory::new();
        let cache = CompileCache::new(&root.0).unwrap();
        let source = "function f(a=3) { /* λ */ return a*7; } f()+':'+f.toString()";
        for _ in 0..2 {
            let body = cache
                .parse(source, false)
                .unwrap_or_else(|e| panic!("{}", e.message));
            let mut engine = crate::Engine::new();
            let result = engine
                .interp
                .run_program(&body)
                .ok()
                .expect("program succeeds");
            assert_eq!(
                match &result {
                    crate::value::Value::Str(s) => &**s,
                    _ => panic!("expected string"),
                },
                "21:function f(a=3) { /* λ */ return a*7; }"
            );
        }
        assert!(cache
            .read(&cache.path(source, false), source, false)
            .is_some());
        assert!(cache
            .read(&cache.path(source, false), source, true)
            .is_none());
        assert!(cache
            .read(&cache.path(source, false), "different source", false)
            .is_none());
    }

    #[test]
    fn file_cache_hit_restores_deferred_bodies_and_rebinds_path() {
        let root = Directory::new();
        let cache = CompileCache::new(&root.0).unwrap();
        let source = "function f() {\n try { return (\n   missing.x[0]\n ); } catch (e) { throw e; } finally {}\n}\nf();";
        let mut original = Locations::new("original.js", source, 0, source.len());
        parse_file(Some(&cache), source, &mut original, None)
            .unwrap_or_else(|e| panic!("{}", e.message));
        let mut loaded = Locations::new("loaded.js", source, 0, source.len());
        let path = cache.path(source, false).with_extension("file.ast");
        // Read directly so a fallback parse cannot mask a broken cache decoder.
        let body = cache
            .read_entry(&path, source, false, Some(&mut loaded))
            .unwrap();
        assert_eq!(loaded.offsets, original.offsets);
        let Stmt::FuncDecl(f) = &body[0] else {
            panic!()
        };
        assert!(!f.body.is_materialized());
        let loc = f.body.locations.as_ref().unwrap();
        assert!(std::rc::Rc::ptr_eq(&loc.file, &loaded.file));
        let Stmt::Try { block, .. } = &f.body[0] else {
            panic!()
        };
        assert_eq!(
            block.locations.as_ref().unwrap().offsets[0] as usize,
            source.find("return").unwrap()
        );
        let Stmt::Return(Some(expr)) = &block[0] else {
            panic!()
        };
        assert_eq!(
            expr.continuation() as usize,
            source.find("missing").unwrap()
        );
        assert!(cache.read(&path, source, false).is_none());
    }

    #[test]
    fn cache_checks_source_across_buffer_boundaries() {
        let root = Directory::new();
        let cache = CompileCache::new(&root.0).unwrap();
        // The UTF-8 character straddles the first comparison buffer.
        let source = format!(
            "/*{}λ{}*/ function f() {{ return 'λ'; }} f()",
            "a".repeat(16381),
            "b".repeat(17000)
        );
        let path = cache.path(&source, false);
        assert!(cache.parse(&source, false).is_ok());
        let body = cache.read(&path, &source, false).unwrap();
        let changed = source.replace("*/", " */").replacen('b', "", 1);
        assert_eq!(source.len(), changed.len());
        assert!(cache.read(&path, &changed, false).is_none());
        drop(source);
        std::fs::remove_file(path).unwrap();
        let mut engine = crate::Engine::new();
        let result = engine.interp.run_program(&body).ok().unwrap();
        assert!(matches!(result, crate::value::Value::Str(s) if &*s == "λ"));
    }

    #[test]
    fn corrupt_missing_or_unwritable_entries_fall_back_to_source() {
        let root = Directory::new();
        let cache = CompileCache::new(&root.0).unwrap();
        let source = "1+2";
        cache
            .parse(source, false)
            .unwrap_or_else(|e| panic!("{}", e.message));
        let path = cache.path(source, false);
        let original = std::fs::read(&path).unwrap();
        for corruption in [vec![], original[..12].to_vec(), {
            let mut bytes = original.clone();
            *bytes.last_mut().unwrap() ^= 1;
            bytes
        }] {
            std::fs::write(&path, corruption).unwrap();
            let body = cache
                .parse(source, false)
                .unwrap_or_else(|e| panic!("{}", e.message));
            let mut engine = crate::Engine::new();
            assert_eq!(
                engine
                    .interp
                    .run_program(&body)
                    .ok()
                    .expect("program succeeds")
                    .as_num_opt(),
                Some(3.0)
            );
        }
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap(); // read/rename fail; execution still succeeds
        assert!(cache.parse(source, false).is_ok());
        assert!(cache.parse("let = ;", false).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn cache_rejects_shared_directory_and_shared_entries() {
        use std::os::unix::fs::PermissionsExt;
        let root = Directory::new();
        let cache = CompileCache::new(&root.0).unwrap();
        cache
            .parse("2", false)
            .unwrap_or_else(|e| panic!("{}", e.message));
        let path = cache.path("2", false);
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(cache.read(&path, "2", false).is_none());
        std::fs::set_permissions(cache.directory(), std::fs::Permissions::from_mode(0o755))
            .unwrap();
        assert!(CompileCache::new(&root.0).is_err());
    }

    #[test]
    fn disk_source_is_stored_once_and_scans_leave_nested_bodies_lazy() {
        use crate::ast::{SCAN_ARGUMENTS, SCAN_THIS};
        let root = Directory::new();
        let cache = CompileCache::new(&root.0).unwrap();
        let source = r#"function outer() {
            function first() { return () => this.x + arguments[0]; }
            function second() { return 2; }
            return first.call(this, arguments[0])() + second();
        } outer.call({x: 4}, 3)"#;
        let path = cache.path(source, false);
        assert!(cache.parse(source, false).is_ok());
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(
            bytes
                .windows(source.len())
                .filter(|s| *s == source.as_bytes())
                .count(),
            1
        );
        let body = cache.read(&path, source, false).unwrap();
        let Stmt::FuncDecl(outer) = &body[0] else {
            panic!()
        };
        let mask = SCAN_ARGUMENTS | SCAN_THIS;
        assert_eq!(outer.scan_flags() & mask, mask);
        assert!(!outer.body.is_materialized());
        let copy = outer.body.clone();
        let Stmt::FuncDecl(second) = &copy[1] else {
            panic!()
        };
        assert_eq!(second.body.len(), 1);
        assert!(!outer.body.is_materialized());
        let Stmt::FuncDecl(first) = &outer.body[0] else {
            panic!()
        };
        assert_eq!(first.scan_flags() & mask, mask);
        assert!(!first.body.is_materialized());
        let mut engine = crate::Engine::new();
        assert_eq!(
            engine.interp.run_program(&body).ok().unwrap().as_num_opt(),
            Some(9.0)
        );
    }

    #[cfg(unix)]
    #[test]
    fn cache_does_not_follow_entry_symlinks() {
        let root = Directory::new();
        let cache = CompileCache::new(&root.0).unwrap();
        let source = "let answer = 42;";
        assert!(cache.parse(source, false).is_ok());
        let path = cache.path(source, false);
        let target = path.with_extension("other");
        std::fs::rename(&path, &target).unwrap();
        std::os::unix::fs::symlink(&target, &path).unwrap();
        assert!(cache.read(&path, source, false).is_none());
        assert!(cache.parse(source, false).is_ok());
        assert!(path.symlink_metadata().unwrap().is_file());
    }

    /// Count declarations equally. A stored image alone doesn't count.
    /// The compiler must accept it without forcing the deferred AST.
    #[test]
    #[ignore = "manual bytecode coverage over repository benchmarks"]
    fn cache_verified_coverage() {
        let scripts = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts");
        let mut files: Vec<_> = std::fs::read_dir(scripts)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        files.sort();
        let (mut declarations, mut verified) = (0, 0);
        for path in files {
            let name = path.file_name().unwrap().to_string_lossy();
            if !name.starts_with("bench-js-") || !name.ends_with(".js") {
                continue;
            }
            let source = std::fs::read_to_string(&path).unwrap();
            let root = Directory::new();
            let cache = CompileCache::new(&root.0).unwrap();
            assert!(cache.parse(&source, false).is_ok(), "{name}");
            // Parse independently, without a write that could install
            // cold images on the supposedly uncached reference functions.
            let reference = parse(&source, false).unwrap_or_else(|e| panic!("{}", e.message));
            let mut first = Vec::new();
            for pass in 0..2 {
                let body = cache
                    .read(&cache.path(&source, false), &source, false)
                    .unwrap();
                #[cfg(lumen_reflink)]
                if pass == 0 {
                    let mapped = cache.recent.borrow().is_some();
                    println!("MAPPED {name} {mapped}");
                    if std::env::var_os("LUMEN_REQUIRE_MMAP").is_some() {
                        assert!(mapped, "{name}");
                    }
                }
                assert_eq!(body.len(), reference.len(), "{name}");
                let mut count = 0;
                let mut hits = Vec::new();
                for (original, restored) in reference.iter().zip(&body) {
                    let (Stmt::FuncDecl(before), Stmt::FuncDecl(f)) = (original, restored) else {
                        assert!(!matches!(original, Stmt::FuncDecl(_)));
                        assert!(!matches!(restored, Stmt::FuncDecl(_)));
                        continue;
                    };
                    count += 1;
                    assert_eq!(before.name, f.name);
                    let function = f.name.as_deref().unwrap_or_default();
                    let expected = crate::bytecode::compile(before);
                    let actual = crate::bytecode::compile(f);
                    let result = match (expected, actual) {
                        (Some(a), Some(b)) => {
                            assert_eq!(a.jit_slot_names(), b.jit_slot_names(), "{name} {function}");
                            assert_eq!(
                                format!("{:?}", a.jit_ops()),
                                format!("{:?}", b.jit_ops()),
                                "{name} {function}"
                            );
                            if f.body.bytecode_image().is_some() && !f.body.is_materialized() {
                                hits.push(function);
                                "verified"
                            } else {
                                "compiled"
                            }
                        }
                        (None, None) => "interpreter",
                        _ => panic!("compiler eligibility changed for {name} {function}"),
                    };
                    if pass == 0 {
                        first.push(result);
                    } else {
                        assert_eq!(first[count - 1], result, "{name} {function}");
                        println!("CHECK {name} {count} {function} {result}");
                    }
                }
                if pass == 0 {
                    continue;
                }
                declarations += count;
                verified += hits.len();
                println!("COVER {name} {count} {} {}", hits.len(), hits.join(","));
            }
        }
        assert!(declarations > 0);
        println!("Verified {verified} of {declarations} top-level functions");
    }

    #[test]
    #[ignore = "manual disk cache benchmark"]
    fn cache_hit_benchmark() {
        let source = (0..4000)
            .map(|i| {
                format!(
                    "function fn{i}(req,res) {{ const id=req.params.id * {i}+1; \
                     const items = req.body.items.filter(x => x.kind === 'a{i}'); \
                     return res.json({{id,count:items.length,ok:id>{i}}}); }}\n"
                )
            })
            .collect::<String>();
        let root = Directory::new();
        let cache = CompileCache::new(&root.0).unwrap();
        assert!(cache.parse(&source, false).is_ok());
        let size = cache.path(&source, false).metadata().unwrap().len();
        let mut times = Vec::new();
        for _ in 0..31 {
            let start = std::time::Instant::now();
            let body = cache
                .read(&cache.path(&source, false), &source, false)
                .unwrap();
            assert_eq!(body.len(), 4000);
            std::hint::black_box(&body);
            times.push(start.elapsed().as_micros());
            if times.len() == 1 {
                println!("first read {} us", times[0]);
            }
        }
        times.sort_unstable();
        println!(
            "source {} B, entry {size} B, median {} us",
            source.len(),
            times[15]
        );
    }

    #[test]
    fn standalone_snapshot_outlives_the_file() {
        let root = Directory::new();
        std::fs::create_dir(&root.0).unwrap();
        let path = root.0.join("program.snap");
        let bytes = crate::compile_snapshot("function lazy(x){ /* β */ return x*3; }").unwrap();
        std::fs::write(&path, &bytes).unwrap();
        let mut engine = crate::Engine::new();
        engine.eval_snapshot_file(&path, false).unwrap();
        std::fs::write(&path, []).unwrap();
        let result = engine.eval("lazy(7)+':'+lazy.toString()", false).unwrap();
        assert!(
            matches!(result,crate::Completion::Value(s) if s=="21:function lazy(x){ /* β */ return x*3; }")
        );
        assert!(engine.eval_snapshot_file(&path, false).is_err());
    }

    #[test]
    #[ignore = "manual standalone snapshot benchmark"]
    fn standalone_snapshot_benchmark() {
        let root = Directory::new();
        std::fs::create_dir(&root.0).unwrap();
        let path = root.0.join("bundle.snap");
        let source = (0..4000).map(|i| {
            format!("function fn{i}(a,n,p){{var s={i}; for(var i=0;i<n;i++) s+=a[i]; p.x+=s; return p.x;}}\n")
        }).collect::<String>();
        let bytes = crate::compile_snapshot(&source).unwrap();
        std::fs::write(&path, &bytes).unwrap();
        let mut times = [Vec::new(), Vec::new(), Vec::new()];
        for run in 0..21 {
            for j in 0..3 {
                let mode = (run + j) % 3;
                let start = std::time::Instant::now();
                let body = match mode {
                    0 => crate::snapshot::decode_eager(&std::fs::read(&path).unwrap()),
                    1 => crate::snapshot::decode_owned(std::fs::read(&path).unwrap()),
                    _ => crate::snapshot::decode_file(&path),
                }
                .unwrap();
                times[mode].push(start.elapsed().as_micros());
                assert_eq!(body.len(), 4000);
                std::hint::black_box(body);
            }
        }
        let [eager, lazy, file] = times.map(|mut v| {
            v.sort_unstable();
            v[10]
        });
        println!(
            "snapshot {} B, eager {eager} us, owned lazy {lazy} us, file {file} us",
            bytes.len()
        );
    }

    #[test]
    fn bytecode_hit_runs_without_materializing_the_body() {
        use crate::bytecode::Tier;
        let root = Directory::new();
        let cache = CompileCache::new(&root.0).unwrap();
        let source = "function f(a,n,p){var s=0; for(var i=0;i<n;i++) s+=a[i]; p.x+=s; return p.x;} f(new Float64Array([2,4,8]),3,{x:1})";
        for tier in [Tier::Bytecode, Tier::Jit, Tier::Interp] {
            assert!(cache.parse(source, false).is_ok());
            let path = cache.path(source, false);
            let body = cache.read(&path, source, false).unwrap();
            let Stmt::FuncDecl(f) = &body[0] else {
                panic!()
            };
            assert!(!f.body.is_materialized());
            let (bytes, range) = f.body.bytecode_image().expect("expected VM image");
            #[cfg(lumen_reflink)]
            if std::env::var_os("LUMEN_REQUIRE_MMAP").is_some() {
                assert!(matches!(&*bytes, crate::snapshot::Bytes::Mapped(..)));
            }
            assert!(!range.is_empty());
            drop(bytes);
            // The mapping and toString view must survive in-place truncation.
            std::fs::write(&path, []).unwrap();
            assert!(f.source.as_deref().unwrap().ends_with("return p.x;}"));
            let mut engine = crate::Engine::new();
            engine.set_tier(tier);
            let result = engine.interp.run_program(&body).ok().unwrap();
            assert_eq!(result.as_num_opt(), Some(15.0));
            if tier != Tier::Interp {
                assert!(matches!(f.code.get(), Some(Some(_))));
                assert!(!f.body.is_materialized());
            } else {
                assert!(f.code.get().is_none());
            }
        }
    }

    #[test]
    fn verified_calls_keys_and_branch_joins_keep_the_tree_deferred() {
        use crate::bytecode::Tier;
        let root = Directory::new();
        let cache = CompileCache::new(&root.0).unwrap();
        for (source,expected) in [
            ("function f(x){var y=new Int32Array(5);y[2]=x; y[2]^=3; return Math.max(y[2],4);} f(8)",11.0),
            ("function f(x){var a=[x,x+1], b=[2,3], r={x:x,t:b}; a[0]++;r.x++;return r.x+a[0]+r.t[0];} f(4)",12.0),
            ("function f(x){var o={x:1,x:x}; return o.x + (/a+/i.test('AA')?2:0);} f(7)",9.0),
            ("function f(x){return (x instanceof Array && 'length' in x) ? x.length**2 : 0;} f([1,2,3])",9.0),
            ("function f(){var t=[1,true,null,'a']; t[0]++; return t[0];} f()+f()",4.0),
            ("function f(){return ++counter;} var counter=3; f()+f()",9.0),
            ("function f(a,k){return a[k](5) + a.x(7);} f({x:Math.abs},'x')",12.0),
            ("function f(x){return (x ? 'abc' : 'abcd').length+(x??0);} f(4)+f(null)",11.0),
            ("function f(x){return (x && true) ? x++ : 0;} f(17)",17.0),
            ("function f(x){return Number(x) + (typeof x === 'string' ? 1 : 0);} f('41')",42.0),
        ] {
            assert!(cache.parse(source,false).is_ok());
            for tier in [Tier::Bytecode,Tier::Jit] {
                let body=cache.read(&cache.path(source,false),source,false).unwrap();
                let Stmt::FuncDecl(f)=&body[0] else {panic!()};
                assert!(f.body.bytecode_image().is_some(),"{source}");
                let mut engine=crate::Engine::new();
                engine.set_tier(tier);
                engine.set_tier_threshold(0);
                assert_eq!(engine.interp.run_program(&body).ok().unwrap().as_num_opt(),Some(expected),"{source}");
                assert!(matches!(f.code.get(),Some(Some(_))),"{source}");
                assert!(!f.body.is_materialized(),"{source}");
            }
        }
    }

    #[test]
    fn cold_image_is_consumed_once_and_invalidated_by_ast_mutation() {
        let root = Directory::new();
        let cache = CompileCache::new(&root.0).unwrap();
        let body = cache
            .parse(
                "function f(n){var x=0; for(var i=0;i<n;i++) x+=i; return x;}",
                false,
            )
            .ok()
            .unwrap();
        let Stmt::FuncDecl(f) = &body[0] else {
            panic!()
        };
        let mut copy = f.body.clone();
        assert!(copy.clone().take_cold_image().is_some());
        copy.clear();
        assert!(copy.take_cold_image().is_none());
        assert!(crate::bytecode::compile(f).is_some());
        assert!(f.body.take_cold_image().is_none());
    }

    #[test]
    fn malformed_vm_image_recompiles_the_validated_ast() {
        let root = Directory::new();
        let cache = CompileCache::new(&root.0).unwrap();
        let source = "function plus(x){return x+1;} plus(41)";
        assert!(cache.parse(source, false).is_ok());
        let path = cache.path(source, false);
        let body = cache.read(&path, source, false).unwrap();
        let Stmt::FuncDecl(f) = &body[0] else {
            panic!()
        };
        let (_, range) = f.body.bytecode_image().unwrap();
        let start = 25 + source.len();
        let mut bytes = std::fs::read(&path).unwrap();
        // Warm the proof on the previous immutable clone. A new clone
        // must not inherit it, even at the exact same offsets. Replace
        // ReturnUndef with a legal Pop that underflows the empty stack.
        assert!(crate::bytecode::compile(f).is_some());
        assert!(!f.body.is_materialized());
        bytes[start + range.end - 1] = 40;
        let checksum = hash(&bytes[start..]);
        bytes[17..25].copy_from_slice(&checksum.to_le_bytes());
        std::fs::write(&path, bytes).unwrap();
        let body = cache.read(&path, source, false).unwrap();
        let Stmt::FuncDecl(f) = &body[0] else {
            panic!()
        };
        assert!(f.body.bytecode_image().is_some());
        assert!(!f.body.is_materialized());
        let mut engine = crate::Engine::new();
        engine.set_tier(crate::bytecode::Tier::Jit);
        assert_eq!(
            engine.interp.run_program(&body).ok().unwrap().as_num_opt(),
            Some(42.0)
        );
        assert!(f.body.is_materialized());
    }

    #[test]
    fn repeated_file_hits_rebind_locations_and_keep_nested_images_lazy() {
        let root = Directory::new();
        let cache = CompileCache::new(&root.0).unwrap();
        let source =
            "function outer(){function inner(x){var y=x*3;return y+1;}return inner(2);} outer()";
        let mut before = Locations::new("first.js", source, 0, source.len());
        assert!(parse_file(Some(&cache), source, &mut before, None).is_ok());
        let path = cache.path(source, false).with_extension("file.ast");
        for name in ["second.js", "third.js"] {
            let mut locations = Locations::new(name, source, 0, source.len());
            let body = cache
                .read_entry(&path, source, false, Some(&mut locations))
                .unwrap();
            let Stmt::FuncDecl(f) = &body[0] else {
                panic!()
            };
            assert!(!f.body.is_materialized());
            let Stmt::FuncDecl(inner) = &f.body[0] else {
                panic!()
            };
            assert!(std::rc::Rc::ptr_eq(
                &locations.file,
                &inner.body.locations.as_ref().unwrap().file
            ));
            assert!(inner.body.bytecode_image().is_some());
            assert!(crate::bytecode::compile(inner).is_some());
            assert!(!inner.body.is_materialized());
            let mut engine = crate::Engine::new();
            assert_eq!(
                engine.interp.run_program(&body).ok().unwrap().as_num_opt(),
                Some(7.0)
            );
        }
    }

    #[test]
    #[ignore = "manual bytecode restore benchmark"]
    fn cache_restore_benchmark() {
        let source = (0..2000).map(|i| {
            format!("function fn{i}(a,n,p){{var s={i}; for(var i=0;i<n;i++) s+=a[i]; p.x+=s; return p.x;}}\n")
        }).collect::<String>();
        let root = Directory::new();
        let cache = CompileCache::new(&root.0).unwrap();
        let start = std::time::Instant::now();
        assert!(cache.parse(&source, false).is_ok());
        let cold = start.elapsed().as_micros();
        let path = cache.path(&source, false);
        let mut times = Vec::new();
        for _ in 0..15 {
            let start = std::time::Instant::now();
            let body = cache.read(&path, &source, false).unwrap();
            let chunks = body
                .iter()
                .map(|stmt| {
                    let Stmt::FuncDecl(f) = stmt else { panic!() };
                    crate::bytecode::compile(f).unwrap()
                })
                .collect::<Vec<_>>();
            times.push(start.elapsed().as_micros());
            if times.len() == 1 {
                println!("first read {} us", times[0]);
            }
            assert_eq!(chunks.len(), 2000);
            std::hint::black_box(chunks);
        }
        times.sort_unstable();
        println!(
            "restore {} B, entry {} B, cold {cold} us, median {} us",
            source.len(),
            path.metadata().unwrap().len(),
            times[7]
        );
    }
}
