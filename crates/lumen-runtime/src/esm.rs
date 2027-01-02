//! The ES-module loader for the runtime: resolves an `import` specifier to a canonical key +
//! source, which the engine's `eval_module` consults for every dependency. The engine already
//! runs the module graph (linking, top-level await); this is just resolution + the
//! CommonJS/builtin interop bridge.
//!
//! Resolution:
//! - `node:x` or a bare builtin name -> a synthetic re-export module (generated on demand, so
//!   named imports like `import { readFileSync } from "node:fs"` work).
//! - relative/absolute -> a file on disk, directory index or `package.json` main. Explicit
//!   `.mjs`/`.mts` and `.cjs`/`.cts` extensions set the module kind. For `.js` and `.ts`,
//!   the nearest package decides. CommonJS modules bridge through the global `require`.
//! - bare package -> the `node_modules` walk; an ESM entry (`.mjs`, or `package.json`
//!   `type:module` / `exports` import condition / `module`) loads as real ESM, else it's
//!   default-only CJS interop via `require`. A selected export must resolve to the exact file.
//!   Check subpath exports before probing literal files such as `hono/logger`.
//!
//! Deferred (documented, not silently wrong): named imports from a CommonJS *package* (Node
//! uses source static-analysis we don't), import maps.

use crate::jsx;
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;

pub use lumen_node::BuiltinModules;

fn builtin_source<'a>(name: &str, keys: impl IntoIterator<Item = &'a str>) -> String {
    let default = if name == "bun:sqlite" {
        "__m.default"
    } else {
        "__m"
    };
    let keys = keys.into_iter();
    let count = keys.size_hint().1.unwrap_or(0);
    let mut source = String::with_capacity(96 + count * 64);
    let mut refresh = String::with_capacity(count * 40);
    for key in keys {
        // Match the bridge's existing ASCII IdentifierName filter. Only accepted names
        // enter the generated source; punctuation and quotes cannot inject a statement.
        let mut bytes = key.bytes();
        let valid = bytes
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == b'_' || c == b'$')
            && bytes.all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'$');
        if !valid || key == "default" {
            continue;
        }
        source.push_str("export let ");
        source.push_str(key);
        source.push_str(";\n");
        refresh.push_str(key);
        refresh.push_str(" = __m[\"");
        refresh.push_str(key);
        refresh.push_str("\"];\n");
    }
    source.push_str("const __m = globalThis.__esmBuiltin(");
    source.push_str(&js_string_literal(name));
    source.push_str(", __m => {\n");
    source.push_str(&refresh);
    source.push_str("});\nexport default ");
    source.push_str(default);
    source.push_str(";\n");
    source
}

const EXTENSIONS: [&str; 5] = [".mjs", ".js", ".jsx", ".json", ".cjs"];

#[derive(Clone, Default)]
pub(crate) struct ModulePaths {
    pub files: Rc<RefCell<HashMap<String, String>>>,
    pub error: Rc<std::cell::Cell<Option<(&'static str, String)>>>,
}

/// Build the loader closure `eval_module` wants. It owns everything (`'static`); the engine
/// caches results by the canonical key we return, so returning a stable realpath per file is
/// what dedupes shared dependencies. Suffixed keys are recorded in `paths` so referrers and
/// `import.meta` keep real `#`/`?` filesystem paths intact.
pub(crate) fn make_loader_with_paths(
    builtins: BuiltinModules,
    paths: ModulePaths,
) -> impl Fn(&str, &str, Option<&str>) -> Option<(String, String)> {
    move |specifier, referrer, attr_type| {
        resolve(specifier, referrer, &builtins, attr_type, &paths, None)
    }
}

/// Temporary state for one static import graph. Drop it before evaluating
/// any module so dynamic imports can observe new files and package scopes.
#[derive(Default)]
struct GraphCache {
    scopes: HashMap<PathBuf, bool>,
    sources: HashMap<PathBuf, (String, String)>,
    source_bytes: usize,
}

pub(crate) fn eval_entry(
    engine: &mut lumen_host::Engine,
    source: &str,
    key: &str,
    builtins: BuiltinModules,
    paths: ModulePaths,
) -> Result<lumen_host::Completion, lumen_host::ParseError> {
    let graph = Rc::new(RefCell::new(Some(GraphCache::default())));
    let cache = graph.clone();
    engine.eval_module_attrs_with_cleanup(
        source,
        key,
        move |specifier, referrer, attr_type| {
            resolve(
                specifier,
                referrer,
                &builtins,
                attr_type,
                &paths,
                cache.borrow_mut().as_mut(),
            )
        },
        move || {
            graph.borrow_mut().take();
        },
    )
}

pub(crate) fn require_esm(
    ctx: &mut lumen_host::Ctx,
    _: lumen_host::Value,
    args: &[lumen_host::Value],
) -> Result<lumen_host::Value, lumen_host::Value> {
    use lumen_host::Value;
    let Some(Value::Str(filename)) = args.first() else {
        return Ok(Value::Undefined);
    };
    let path = Path::new(filename.as_str());
    if let Some(Value::Str(source)) = args.get(1) {
        let key = module_key(path);
        return ctx.require_module(&key, source.to_string());
    }
    if !file_is_esm(path) {
        return Ok(Value::Undefined);
    }
    let (key, src) = load_as_module(path, false)
        .ok_or_else(|| ctx.make_error("Error", format!("cannot load {filename}")))?;
    ctx.require_module(&key, src)
}

/// Turns a `file://` URL into a filesystem path, percent-decoding it once (as `pathToFileURL`
/// encodes it). Anything without the `file://` prefix is a plain path and is returned unchanged.
/// Reduces a `file://` URL to a path. Returns `None` when the path carries an encoded
/// separator (`%2F`/`%2f`): that byte must not become `/` (it would load `a/b` for `a%2Fb`).
/// On Windows `%5C`/`%5c` is a separator too, so it is refused as well. `%252F` and `%255C`
/// are literal `%2F` and `%5C` in the name and pass through the single decode.
fn file_url_to_path(s: &str) -> Option<String> {
    let Some(rest) = s.strip_prefix("file://") else {
        return Some(s.to_string());
    };
    let mut path = decode_url_path(rest, cfg!(windows))?;
    // Windows file URLs have a leading slash before the drive letter.
    if cfg!(windows) {
        let b = path.as_bytes();
        if b.len() >= 3 && b[0] == b'/' && b[1].is_ascii_alphabetic() && b[2] == b':' {
            path.remove(0);
        }
    }
    Some(path)
}

fn split_url_suffix(value: &str) -> (&str, &str) {
    value.split_at(value.find(['?', '#']).unwrap_or(value.len()))
}

fn decode_url_path(rest: &str, reject_backslash: bool) -> Option<String> {
    let bytes = rest.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            // A malformed or truncated escape is refused, not loaded as a literal path.
            // Both bytes must be ASCII hex digits: from_str_radix alone accepts a leading `+`.
            let hex = bytes.get(i + 1..i + 3)?;
            if !hex.iter().all(u8::is_ascii_hexdigit) {
                return None;
            }
            let v = std::str::from_utf8(hex)
                .ok()
                .and_then(|h| u8::from_str_radix(h, 16).ok())?;
            if v == b'/' || (reject_backslash && v == b'\\') {
                return None;
            }
            out.push(v);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    // Decoded bytes that are not UTF-8 are refused too, like decodeURIComponent does.
    String::from_utf8(out).ok()
}

/// An absolute specifier: a rooted path, or on Windows a drive path (`C:/x` or `C:\\x`), which
/// `Path::join` treats as absolute rather than joining it onto the referrer's directory.
fn is_absolute_specifier(s: &str) -> bool {
    if s.starts_with('/') {
        return true;
    }
    let b = s.as_bytes();
    cfg!(windows)
        && b.len() >= 3
        && b[0].is_ascii_alphabetic()
        && b[1] == b':'
        && (b[2] == b'/' || b[2] == b'\\')
}

fn resolve(
    specifier: &str,
    referrer: &str,
    builtins: &BuiltinModules,
    attr_type: Option<&str>,
    paths: &ModulePaths,
    graph: Option<&mut GraphCache>,
) -> Option<(String, String)> {
    let resolve_package = |specifier: &str, from: &Path| {
        resolve_package_from(specifier, from, |manifest, subpath, reason| {
            if reason == ExportTarget::InvalidSpecifier {
                paths.error.set(Some((
                    "ERR_INVALID_MODULE_SPECIFIER",
                    format!(
                        "Invalid module specifier '{specifier}' imported from {}",
                        from.display()
                    ),
                )));
                return;
            }
            paths.error.set(Some((
                "ERR_PACKAGE_PATH_NOT_EXPORTED",
                if subpath.is_empty() {
                    format!("No exports main defined in {}", manifest.display())
                } else {
                    format!(
                        "Package subpath './{subpath}' is not defined by \"exports\" in {}",
                        manifest.display()
                    )
                },
            )));
        })
    };
    // Bun and node: specifiers are already canonical. Only Node builtins have bare aliases.
    let builtin = builtins.0.get_key_value(specifier).or_else(|| {
        if specifier == "sqlite" {
            return None;
        }
        builtins.0.get_key_value(&format!("node:{specifier}"))
    });
    if let Some((key, exports)) = builtin {
        let exports = exports.as_ref()?;
        let source = exports.source.get_or_init(|| {
            let name = key.strip_prefix("node:").unwrap_or(key);
            builtin_source(
                name,
                exports.keys.iter().filter_map(|key| match key {
                    lumen_host::Value::Str(s) => Some(s.as_str()),
                    _ => None,
                }),
            )
        });
        return Some((key.clone(), source.clone()));
    }

    // A dynamic import's referrer is `import.meta.url`, a `file://` URL — reduce it (and a
    // `file://` specifier) to a plain path for the filesystem resolver. Consult `paths` for
    // query/fragment-suffixed keys instead of splitting real `#`/`?` filesystem names.
    // An encoded separator in a file URL is refused outright, not loaded as a different file.
    let mapped_referrer = if referrer.starts_with("file://") {
        // Strip URL syntax before decoding literal filename characters.
        Some(file_url_to_path(referrer.split(['?', '#']).next()?)?)
    } else {
        paths.files.borrow().get(referrer).cloned()
    };
    let referrer = mapped_referrer.as_deref().unwrap_or(referrer);
    let is_file_url_specifier = specifier.starts_with("file://");
    let (specifier, suffix) = if !is_file_url_specifier && specifier.starts_with('#') {
        // Package subpath imports are exact `package.json#imports` keys, so `#foo?bar`
        // or `#foo#bar` must not be split into `#foo` plus a suffix.
        (specifier, "")
    } else {
        split_url_suffix(specifier)
    };
    let decoded_specifier = if is_file_url_specifier {
        Some(file_url_to_path(specifier)?)
    } else {
        None
    };
    let specifier = decoded_specifier.as_deref().unwrap_or(specifier);
    let identify = |(path, src): (String, String), suffix: &str| {
        if suffix.is_empty() {
            return (path, src);
        }
        let suffix = lumen_web::serialize_file_url_suffix(suffix);
        // Node's file resolution retains the URL search and hash values, but
        // empty delimiters are not part of the canonical module identity.
        let (query, fragment) = suffix.split_at(suffix.find('#').unwrap_or(suffix.len()));
        let query = if query == "?" { "" } else { query };
        let fragment = if fragment == "#" { "" } else { fragment };
        if query.is_empty() && fragment.is_empty() {
            (path, src)
        } else {
            // A NUL cannot occur in a filesystem path. Keep the cache key distinct
            // even from a real file whose name ends in the literal suffix.
            let key = format!("{path}\0{query}{fragment}");
            paths.files.borrow_mut().insert(key.clone(), path);
            (key, src)
        }
    };

    let with_suffix = |entry| identify(entry, suffix);
    let mapped = if specifier.starts_with("./")
        || specifier.starts_with("../")
        || is_absolute_specifier(specifier)
        || specifier.starts_with('#')
        || specifier.starts_with("node:")
    {
        None
    } else {
        resolve_tsconfig_path(specifier, Path::new(referrer).parent()?)
    };

    // A dynamic import from a generated function may have no referrer.
    // Only relative paths need a containing directory.
    let import_path = || {
        if Path::new(specifier).is_absolute() {
            Some(PathBuf::from(specifier))
        } else {
            Some(Path::new(referrer).parent()?.join(specifier))
        }
    };

    // A `with { type: "json" | "text" | "bytes" }` import wants the file's RAW contents — the
    // engine synthesizes the wrapper module itself. No CJS/ESM classification, no JSX transform:
    // the attribute defines the module type, whatever the extension says (importing a `.js` file
    // as text is a spec-tested case).
    if matches!(attr_type, Some("json" | "text" | "bytes")) {
        let mut target_suffix = String::new();
        let file = if let Some(file) = mapped {
            file
        } else if specifier.starts_with("./")
            || specifier.starts_with("../")
            || is_absolute_specifier(specifier)
        {
            let base = import_path()?;
            resolve_file_or_dir(&normalize(&base))?
        } else {
            let (file, _, extra) = resolve_package(specifier, Path::new(referrer).parent()?)?;
            target_suffix = extra;
            file
        };
        let key = lumen_fs::canonicalize(&file)
            .unwrap_or_else(|_| file.to_path_buf())
            .to_string_lossy()
            .into_owned();
        return Some(identify(
            (key, read_raw(&file, attr_type)?),
            &format!("{target_suffix}{suffix}"),
        ));
    }

    if specifier.starts_with("./")
        || specifier.starts_with("../")
        || is_absolute_specifier(specifier)
    {
        let base = import_path()?;
        let path = normalize(&base);
        if let Some(graph) = graph {
            if let Some(entry) = graph.sources.get(&path) {
                return Some(with_suffix(entry.clone()));
            }
            let file = resolve_file_or_dir(&path)?;
            let esm = classify_file(&file, Some(&mut graph.scopes));
            let entry = load_as_module(&file, !esm)?;
            // Keep the extra source copies bounded, and never cache transforms
            // or wrappers. Query/fragment identity is applied after lookup.
            if esm
                && matches!(
                    file.extension().and_then(|e| e.to_str()),
                    Some("js" | "mjs")
                )
                && graph.source_bytes + entry.1.len() <= 1024 * 1024
            {
                graph.source_bytes += entry.1.len();
                graph.sources.insert(path, entry.clone());
            }
            return Some(with_suffix(entry));
        }
        let file = resolve_file_or_dir(&path)?;
        return load_as_module(&file, !file_is_esm(&file)).map(with_suffix);
    }

    if specifier.starts_with('#') {
        let from = Path::new(referrer).parent()?;
        let dir = from
            .ancestors()
            .take_while(|d| !d.ends_with("node_modules"))
            .find(|d| d.join("package.json").is_file())?;
        let pkg = std::fs::read_to_string(dir.join("package.json")).ok()?;
        let target = json_field(json_field(&pkg, "imports")?, specifier)?;
        let entry = parse_string(target)
            .or_else(|| json_string_field(target, "module-sync"))
            .or_else(|| json_string_field(target, "default"))?;
        let relative = Path::new(entry.strip_prefix("./")?);
        if relative.components().any(|c| {
            !matches!(c, std::path::Component::Normal(_)) || c.as_os_str() == "node_modules"
        }) {
            return None;
        }
        let file = dir.join(relative);
        return load_as_module(&file, !file_is_esm(&file)).map(with_suffix);
    }

    if let Some(file) = mapped {
        return load_as_module(&file, !file_is_esm(&file)).map(with_suffix);
    }

    // Bare package name.
    let from = Path::new(referrer).parent()?;
    let (file, is_esm_pkg, target_suffix) = resolve_package(specifier, from)?;
    Some(identify(
        load_as_module(&file, !is_esm_pkg)?,
        &format!("{target_suffix}{suffix}"),
    ))
}

/// Escape `text` as a JavaScript double-quoted string literal (for synthesized module source).
pub(crate) fn js_string_literal(text: &str) -> String {
    js_string_literal_impl(text, false)
}

// JSON text is data, not compiler source or native-path metadata. Escape
// real scalars in the engine's surrogate-escape range in this synthetic
// string literal so the JS lexer canonicalizes them before JSON.parse.
fn json_string_literal(text: &str) -> String {
    js_string_literal_impl(text, true)
}

fn js_string_literal_impl(text: &str, json: bool) -> String {
    let mut lit = String::with_capacity(text.len() + 2);
    lit.push('"');
    for c in text.chars() {
        match c {
            '"' => lit.push_str("\\\""),
            '\\' => lit.push_str("\\\\"),
            '\n' => lit.push_str("\\n"),
            '\r' => lit.push_str("\\r"),
            '\u{2028}' => lit.push_str("\\u2028"),
            '\u{2029}' => lit.push_str("\\u2029"),
            c if (c as u32) < 0x20 => {
                lit.push_str(&format!("\\u{:04x}", c as u32));
            }
            c if json && (c as u32) >= 0x10F800 => {
                lit.push_str(&format!("\\u{{{:x}}}", c as u32));
            }
            c => lit.push(c),
        }
    }
    lit.push('"');
    lit
}

/// Read a file for an attribute import. `text`/`json` decode as UTF-8 the way the web platform's
/// "UTF-8 decode" does — invalid sequences become U+FFFD and a leading BOM is stripped. `bytes`
/// must round-trip exactly, so non-UTF-8 content is latin-1-decoded (one char per byte; the
/// engine re-extracts the original bytes when it builds the `Uint8Array`).
fn read_raw(file: &Path, attr_type: Option<&str>) -> Option<String> {
    let bytes = std::fs::read(file).ok()?;
    Some(match attr_type {
        Some("bytes") => match String::from_utf8(bytes) {
            Ok(t) => t,
            Err(e) => e.into_bytes().iter().map(|&b| b as char).collect(),
        },
        _ => {
            let text = String::from_utf8_lossy(&bytes).into_owned();
            text.strip_prefix('\u{feff}')
                .map(str::to_owned)
                .unwrap_or(text)
        }
    })
}

/// Exact paths entries are local aliases, even when their keys look like URLs.
/// Do not apply the application's tsconfig to imports inside dependencies.
pub(super) fn resolve_tsconfig_path(specifier: &str, from: &Path) -> Option<PathBuf> {
    let (root, config) = read_tsconfig(from)?;
    let options = json_field(&config, "compilerOptions")?;
    let paths = json_field(options, "paths")?;
    let mut targets = json_field(paths, specifier)?.strip_prefix('[')?;
    let base = root.join(json_string_field(options, "baseUrl").unwrap_or_default());
    loop {
        let (target, rest) = parse_string_prefix(targets)?;
        if let Some(file) = resolve_file_or_dir(&normalize(&base.join(target))) {
            return Some(file);
        }
        targets = rest.trim_start().strip_prefix(',')?;
    }
}

/// The nearest tsconfig.json at or above `from`, with its directory.
fn read_tsconfig(from: &Path) -> Option<(PathBuf, String)> {
    let from = std::path::absolute(from).ok()?;
    let root = from
        .ancestors()
        .take_while(|dir| !dir.ends_with("node_modules"))
        .find(|dir| dir.join("tsconfig.json").is_file())?;
    let config = std::fs::read_to_string(root.join("tsconfig.json")).ok()?;
    Some((root.to_path_buf(), config))
}

/// Lower the JSX of `file` with the factories its tsconfig names, or React's.
pub(crate) fn transform_jsx(file: &Path, source: &str) -> Result<String, String> {
    let config = std::path::absolute(file)
        .ok()
        .and_then(|file| read_tsconfig(file.parent()?));
    let options = config
        .as_ref()
        .and_then(|(_, text)| json_field(text, "compilerOptions"));
    let factory = |name| {
        let Some(raw) = options.and_then(|opts| json_field(opts, name)) else {
            return Ok(None);
        };
        parse_string(raw)
            .filter(|value| lumen_host::is_qualified_name(value))
            .map(Some)
            .ok_or_else(|| format!("invalid {name} in tsconfig.json: expected a qualified name"))
    };
    jsx::transform(
        source,
        factory("jsxFactory")?.as_deref().unwrap_or(jsx::FACTORY),
        factory("jsxFragmentFactory")?
            .as_deref()
            .unwrap_or(jsx::FRAGMENT),
    )
}

/// A resolved file (existing path, extension probe, or directory index/main). `None` if
/// nothing matches.
pub(super) fn resolve_file_or_dir(base: &Path) -> Option<PathBuf> {
    if let Some(f) = resolve_file(base) {
        return Some(f);
    }
    if base.is_dir() {
        return resolve_directory(base).ok().flatten().map(|(path, _)| path);
    }
    None
}

fn resolve_file(base: &Path) -> Option<PathBuf> {
    if base.is_file() {
        return Some(base.to_path_buf());
    }
    for ext in EXTENSIONS {
        let mut s = base.as_os_str().to_os_string();
        s.push(ext);
        let candidate = PathBuf::from(s);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

enum DirectoryError {
    Blocked(PathBuf, ExportTarget),
    MissingExport,
}

/// A selected export is final. Only legacy packages can fall back to index.js.
fn resolve_directory(dir: &Path) -> Result<Option<(PathBuf, String)>, DirectoryError> {
    let pkg = dir.join("package.json");
    if let Ok(text) = std::fs::read_to_string(&pkg) {
        let path = match exports_entry(&text) {
            Some(reason @ (ExportTarget::Blocked | ExportTarget::InvalidSpecifier)) => {
                return Err(DirectoryError::Blocked(pkg, reason))
            }
            Some(ExportTarget::Path(entry)) => {
                let target = normalize(&dir.join(entry.path));
                return target
                    .is_file()
                    .then_some(Some((target, entry.suffix)))
                    .ok_or(DirectoryError::MissingExport);
            }
            None => legacy_entry(&text),
        };
        if let Some(path) = path {
            let target = normalize(&dir.join(path));
            if let Some(f) = resolve_file(&target).or_else(|| resolve_file(&target.join("index"))) {
                return Ok(Some((f, String::new())));
            }
        }
    }
    Ok(resolve_file(&dir.join("index")).map(|file| (file, String::new())))
}

/// The `node_modules` walk. Returns the resolved file and whether the package is ESM (so the
/// caller loads real ESM vs. a CJS default-export wrapper).
pub(super) fn resolve_node_modules(name: &str, start: &Path) -> Option<(PathBuf, bool)> {
    resolve_package_from(name, start, |_, _, _| {}).map(|(file, esm, _)| (file, esm))
}

fn resolve_package_from(
    name: &str,
    start: &Path,
    blocked: impl FnOnce(&Path, &str, ExportTarget),
) -> Option<(PathBuf, bool, String)> {
    let subpath = package_subpath(name);
    let mut dir = Some(start);
    while let Some(d) = dir {
        if d.file_name().is_some_and(|n| n == "node_modules") {
            dir = d.parent();
            continue;
        }
        // Check explicit exclusions before probing literal files or ancestor packages.
        if let Some(subpath) = &subpath {
            let pkg_dir = package_dir(d, name);
            let manifest = pkg_dir.join("package.json");
            if let Ok(pkg) = std::fs::read_to_string(&manifest) {
                match exports_subpath(&pkg, subpath) {
                    Some(reason @ (ExportTarget::Blocked | ExportTarget::InvalidSpecifier)) => {
                        blocked(&manifest, subpath, reason);
                        return None;
                    }
                    Some(ExportTarget::Path(entry)) => {
                        let file = normalize(&pkg_dir.join(entry.path));
                        return file.is_file().then(|| {
                            let esm = file_is_esm(&file);
                            (file, esm, entry.suffix)
                        });
                    }
                    None => {}
                }
            }
        }
        let target = d.join("node_modules").join(name);
        if target.is_dir() {
            let entry = match resolve_directory(&target) {
                Ok(entry) => entry,
                Err(DirectoryError::MissingExport) => return None,
                Err(DirectoryError::Blocked(manifest, reason)) => {
                    blocked(&manifest, subpath.as_deref().unwrap_or(""), reason);
                    return None;
                }
            };
            if let Some((f, suffix)) = entry {
                // The resolved file's own nearest package.json decides ESM-ness — a package can
                // ship an ESM build under `dist/es/` with its own `{"type":"module"}`.
                let esm = file_is_esm(&f);
                return Some((f, esm, suffix));
            }
        }
        // A bare specifier can also point straight at a file (`pkg/sub.js`).
        if let Some(f) = resolve_file(&target) {
            let esm = file_is_esm(&f);
            return Some((f, esm, String::new()));
        }
        dir = d.parent();
    }
    None
}

/// The package root for a bare specifier under `<parent>/node_modules`: the first path segment,
/// or the first two for a scoped `@scope/name`.
fn package_dir(parent: &Path, name: &str) -> PathBuf {
    let mut parts = name.split('/');
    let mut pkg = String::new();
    if let Some(first) = parts.next() {
        pkg.push_str(first);
        if first.starts_with('@') {
            if let Some(scope_name) = parts.next() {
                pkg.push('/');
                pkg.push_str(scope_name);
            }
        }
    }
    parent.join("node_modules").join(pkg)
}

fn package_is_esm(pkg_dir: &Path) -> bool {
    std::fs::read_to_string(pkg_dir.join("package.json"))
        .ok()
        .is_some_and(|t| json_string_field(&t, "type").as_deref() == Some("module"))
}

/// Resolve the canonical key and source. CommonJS dependencies get a wrapper.
fn module_key(file: &Path) -> String {
    lumen_fs::canonicalize(file)
        .unwrap_or_else(|_| file.to_path_buf())
        .to_string_lossy()
        .into_owned()
}

fn load_as_module(file: &Path, cjs_default: bool) -> Option<(String, String)> {
    let ext = file.extension().and_then(|e| e.to_str()).unwrap_or("");
    // For ordinary ESM, the kernel has already resolved every component
    // during open. Avoid a second walk through each ancestor on Linux.
    #[cfg(target_os = "linux")]
    if matches!(ext, "mjs" | "mts") || (!cjs_default && matches!(ext, "js" | "ts")) {
        use std::io::Read;
        use std::os::fd::AsRawFd;
        let mut input = std::fs::File::open(file).ok()?;
        let key = std::fs::read_link(format!("/proc/self/fd/{}", input.as_raw_fd()))
            .ok()
            .filter(|path| {
                path.is_absolute() && !path.as_os_str().as_encoded_bytes().ends_with(b" (deleted)")
            })
            .map(|path| path.to_string_lossy().into_owned())
            .unwrap_or_else(|| module_key(file));
        let mut source = String::new();
        input.read_to_string(&mut source).ok()?;
        return Some((key, source));
    }
    let key = module_key(file);
    let source = match ext {
        "json" => {
            // Route through JSON.parse rather than embedding the text as an expression: an
            // object literal would give `"__proto__"` keys prototype-SETTING semantics (a
            // pollution vector), where JSON.parse creates a plain own data property — the same
            // semantics as a `with { type: "json" }` import.
            let text = std::fs::read_to_string(file).ok()?;
            format!("export default JSON.parse({});", json_string_literal(&text))
        }
        "wasm" => wasm_source(&std::fs::read(file).ok()?),
        "mjs" | "mts" => std::fs::read_to_string(file).ok()?,
        "jsx" => {
            let text = std::fs::read_to_string(file).ok()?;
            // The loader returns source or None (module not found). Surface the
            // transform error through module evaluation, as for malformed Wasm.
            transform_jsx(file, &text).unwrap_or_else(|error| {
                let message =
                    js_string_literal(&format!("JSX transform failed for {key}: {error}"));
                // Keep export declarations so linking a named or default import
                // cannot mask the configuration error with a missing export.
                let declarations =
                    jsx::transform(&text, jsx::FACTORY, jsx::FRAGMENT).unwrap_or_default();
                format!("throw new SyntaxError({message});\n{declarations}")
            })
        }
        "cjs" | "cts" => cjs_wrapper(&key, source_of(file)),
        _ if cjs_default => cjs_wrapper(&key, source_of(file)),
        _ => std::fs::read_to_string(file).ok()?,
    };
    Some((key, source))
}

// Use the same bytes for discovering the bindings and instantiating the
// module. A string literal avoids building an AST node per input byte.
fn wasm_source(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let (imports, exports) = match lumen_web::wasm_module_names(bytes) {
        Ok(names) => names,
        Err(error) => {
            return format!(
                "throw new WebAssembly.CompileError({});",
                js_string_literal(&error)
            );
        }
    };
    let mut source = String::from("const imports = Object.create(null);\n");
    for (index, name) in imports.iter().enumerate() {
        let name = js_string_literal(name);
        writeln!(
            source,
            "import * as m{index} from {name}; imports[{name}] = m{index};"
        )
        .unwrap();
    }
    let binary: String = bytes.iter().map(|&b| char::from(b)).collect();
    writeln!(
        source,
        "const bytes = Uint8Array.from({}, c => c.charCodeAt(0));",
        js_string_literal(&binary)
    )
    .unwrap();
    source.push_str(
        "const instance = new WebAssembly.Instance(new WebAssembly.Module(bytes), imports);\n",
    );
    for (index, name) in exports.iter().enumerate() {
        let name = js_string_literal(name);
        writeln!(
            source,
            "const e{index} = instance.exports[{name}]; export {{ e{index} as {name} }};"
        )
        .unwrap();
    }
    source
}

/// Explicit module extensions override the package type. For `.js` and `.ts`, the nearest
/// enclosing `package.json` selects ESM with `"type": "module"`, otherwise CommonJS.
pub fn file_is_esm(file: &Path) -> bool {
    classify_file(file, None)
}

fn classify_file(file: &Path, scopes: Option<&mut HashMap<PathBuf, bool>>) -> bool {
    match file.extension().and_then(|e| e.to_str()) {
        Some("mjs" | "mts") => return true,
        Some("cjs" | "cts") => return false,
        _ => {}
    }
    let Some(parent) = file.parent() else {
        return false;
    };
    let mut result = false;
    for dir in parent.ancestors() {
        if dir.ends_with("node_modules") {
            break;
        }
        if let Some(&cached) = scopes.as_ref().and_then(|map| map.get(dir)) {
            result = cached;
            break;
        }
        if dir.join("package.json").is_file() {
            result = package_is_esm(dir);
            break;
        }
    }
    if let Some(scopes) = scopes {
        scopes.entry(parent.to_owned()).or_insert(result);
    }
    result
}

/// Read a file's source (empty on failure — the wrapper still yields a working default export).
fn source_of(file: &Path) -> String {
    std::fs::read_to_string(file).unwrap_or_default()
}

/// A synthetic ESM module bridging a CommonJS file: `require(path)`'s result is the default
/// export, and each export name statically discovered in the source becomes a live named export.
/// This is the cjs-module-lexer interop that lets `import { x } from './cjs-file'` link.
fn cjs_wrapper(abs_path: &str, source: String) -> String {
    let mut out = format!(
        "const __m = globalThis.require({});\nexport default __m;\n",
        js_string(abs_path)
    );
    let mut names = Vec::new();
    let mut seen = std::collections::HashSet::new();
    collect_cjs_exports(&source, Path::new(abs_path), 0, &mut names, &mut seen);
    for name in names {
        // `export const NAME = __m["NAME"];` — a live binding onto the CJS export (undefined if
        // the static scan over-approximated, which is harmless).
        out.push_str(&format!(
            "export const {name} = __m[{}];\n",
            js_string(&name)
        ));
    }
    out
}

/// Discover a CJS module's export names, following `module.exports = require('./x')` /
/// `Object.assign(module.exports, require('./x'))` re-exports transitively (bounded depth) — the
/// pattern that indirection files like `react-dom/server.js` use. `file` is the module being
/// scanned, so relative re-export targets can be resolved and read.
fn collect_cjs_exports(
    src: &str,
    file: &Path,
    depth: u32,
    names: &mut Vec<String>,
    seen: &mut std::collections::HashSet<String>,
) {
    let mut spreads = Vec::new();
    for name in scan_cjs_exports(src, &mut spreads) {
        add_export(names, seen, &name);
    }
    if depth >= 4 {
        return; // guard against cycles / pathological chains
    }
    for spec in reexport_requires(src).into_iter().chain(spreads) {
        if !spec.starts_with('.') {
            continue; // only follow relative re-exports (a bare package is its own module)
        }
        if let Some(target) = file
            .parent()
            .and_then(|d| resolve_relative_cjs(&d.join(&spec)))
        {
            if let Ok(sub) = std::fs::read_to_string(&target) {
                if file_is_esm(&target) {
                    for name in lumen_host::Ctx::explicit_export_names(&sub) {
                        add_export(names, seen, &name);
                    }
                } else {
                    collect_cjs_exports(&sub, &target, depth + 1, names, seen);
                }
            }
        }
    }
}

/// Resolve a relative `require` target to a file (exact, then `.js`/`.cjs`/`.json` *appended*,
/// then `index.js`), for re-export following. Extensions are appended, not substituted, so
/// `require('./server.node')` resolves to `server.node.js` rather than `server.js`.
fn resolve_relative_cjs(base: &Path) -> Option<PathBuf> {
    let base = normalize(base);
    if base.is_file() {
        return Some(base);
    }
    for ext in [".js", ".cjs", ".json"] {
        let mut s = base.as_os_str().to_os_string();
        s.push(ext);
        let cand = PathBuf::from(s);
        if cand.is_file() {
            return Some(cand);
        }
    }
    let index = base.join("index.js");
    index.is_file().then_some(index)
}

/// The relative specifiers a module re-exports wholesale: `module.exports = require('X')` and
/// `Object.assign(module.exports, require('X'))`.
fn reexport_requires(src: &str) -> Vec<String> {
    let mut out = Vec::new();
    for (i, _) in src.match_indices("require(") {
        // Look back for a `module.exports =` or `Object.assign(module.exports,` just before.
        let before = src[..i].trim_end();
        let is_reexport = before.ends_with("module.exports =")
            || before.ends_with("module.exports=")
            || before.ends_with("Object.assign(module.exports,")
            || before.ends_with("Object.assign(exports,");
        if !is_reexport {
            continue;
        }
        let after = &src[i + "require(".len()..];
        if let Some(spec) = leading_string_literal(after.trim_start()) {
            out.push(spec);
        }
    }
    out
}

/// Match data descriptors and the simple forwarding getters used by transpilers.
/// The wrapper reads every discovered name, so including a general accessor
/// would run user code even on a default-only import.
fn cjs_descriptor_export(args: &str) -> Option<String> {
    fn tokens<'a>(src: &'a str, sequence: &[&str]) -> Option<&'a str> {
        sequence.iter().try_fold(src.trim_start(), |rest, token| {
            Some(rest.strip_prefix(*token)?.trim_start())
        })
    }
    fn ident(src: &str) -> Option<(&str, &str)> {
        let name = read_ident(src.as_bytes(), 0);
        let first = name.as_bytes().first()?;
        (!first.is_ascii_digit()).then(|| (&src[..name.len()], src[name.len()..].trim_start()))
    }

    let args = args.trim_start();
    let name = leading_string_literal(args)?;
    let mut rest = tokens(&args[name.len() + 2..], &[",", "{"])?;
    if let Some(after) = tokens(rest, &["enumerable"]) {
        rest = tokens(after, &[":", "true", ","])?;
    }
    if let Some(after) = tokens(rest, &["value"]) {
        return tokens(after, &[":"]).map(|_| name);
    }
    rest = tokens(rest, &["get"])?;
    if let Some(after) = tokens(rest, &[":"]) {
        rest = tokens(after, &["function"])?;
    }
    rest = tokens(rest, &["(", ")", "{"])?;
    rest = rest.strip_prefix("return")?;
    if !rest.starts_with(char::is_whitespace) {
        return None;
    }
    let (base, after_base) = ident(rest.trim_start())?;
    // A read through the exports object can invoke another local getter.
    if base == "this" {
        return None;
    }
    rest = after_base;
    if let Some(after) = tokens(rest, &["."]) {
        rest = ident(after)?.1;
    } else if let Some(after) = tokens(rest, &["["]) {
        let key = leading_string_literal(after)?;
        rest = tokens(&after[key.len() + 2..], &["]"])?;
    }
    rest = tokens(rest.strip_prefix(';').unwrap_or(rest), &["}"])?;
    tokens(rest.strip_prefix(',').unwrap_or(rest), &["}"]).map(|_| name)
}

/// Statically discover a CommonJS module's export names — the cjs-module-lexer heuristic. Handles
/// the two dominant shapes: direct assignment (`exports.X =` / `module.exports.X =`) and the
/// `Object.defineProperty(exports, "X", …)` that transpiled ESM emits. A miss just means a name
/// isn't re-exported (same as before); a false positive can invoke a getter during import.
fn scan_cjs_exports(src: &str, spreads: &mut Vec<String>) -> Vec<String> {
    let bytes = src.as_bytes();
    let mut names: Vec<String> = Vec::new();
    let mut seen = std::collections::HashSet::new();

    // `exports.NAME =` and `module.exports.NAME =` (the `module.` prefix is subsumed).
    for (i, _) in src.match_indices("exports.") {
        let start = i + "exports.".len();
        let name = read_ident(bytes, start);
        if !name.is_empty() && next_is_assignment(bytes, start + name.len()) {
            add_export(&mut names, &mut seen, &name);
        }
    }

    // `Object.defineProperty(exports, "NAME", …)` — the transpiler pattern.
    for (i, _) in src.match_indices("defineProperty(") {
        let rest = &src[i + "defineProperty(".len()..];
        let rest = rest.trim_start();
        let rest = rest
            .strip_prefix("module.exports")
            .or_else(|| rest.strip_prefix("exports"));
        if let Some(name) = rest
            .and_then(|rest| rest.trim_start().strip_prefix(','))
            .and_then(cjs_descriptor_export)
        {
            add_export(&mut names, &mut seen, &name);
        }
    }

    // `module.exports = { a, b: … }` — including the `0 && (module.exports = { … })` hint that
    // bundlers (esbuild, tsc) emit specifically for CJS export lexers.
    for (i, _) in src.match_indices("module.exports") {
        let rest = src[i + "module.exports".len()..].trim_start();
        if let Some(rest) = rest.strip_prefix('=') {
            if let Some(rest) = rest.trim_start().strip_prefix('{') {
                for key in object_key_list(rest, spreads) {
                    add_export(&mut names, &mut seen, &key);
                }
            }
        }
    }

    // `__export(target, { name: () => name, … })` — the esbuild/tsc re-export helper.
    for (i, _) in src.match_indices("__export(") {
        let rest = &src[i + "__export(".len()..];
        if let Some(comma) = rest.find(',') {
            if let Some(obj) = rest[comma + 1..].trim_start().strip_prefix('{') {
                for key in object_key_list(obj, &mut Vec::new()) {
                    add_export(&mut names, &mut seen, &key);
                }
            }
        }
    }

    names
}

/// The top-level keys of an object literal, given the text just past its opening `{`. Handles
/// shorthand (`{ a, b }`), `key:` pairs, string keys, and nested braces/brackets/parens/strings.
fn object_key_list(after_brace: &str, spreads: &mut Vec<String>) -> Vec<String> {
    let b = after_brace.as_bytes();
    let mut keys = Vec::new();
    let mut depth = 1usize; // already inside the outer `{`
    let mut expect_key = true;
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        match c {
            b'.' if depth == 1 && expect_key && b[i..].starts_with(b"...") => {
                // Only a top-level spread of a literal require re-exports its keys.
                let rest = after_brace[i + 3..].trim_start();
                if let Some(arg) = rest
                    .strip_prefix("require")
                    .and_then(|s| s.trim_start().strip_prefix('('))
                {
                    let arg = arg.trim_start();
                    if let Some(spec) = leading_string_literal(arg) {
                        if let Some(tail) = arg[spec.len() + 2..].trim_start().strip_prefix(')') {
                            if tail.trim_start().starts_with([',', '}']) {
                                spreads.push(spec);
                            }
                        }
                    }
                }
                expect_key = false;
                i += 3;
            }
            b'{' | b'[' | b'(' => {
                depth += 1;
                expect_key = false;
                i += 1;
            }
            b'}' | b']' | b')' => {
                depth -= 1;
                i += 1;
                if depth == 0 {
                    break;
                }
            }
            b'"' | b'\'' | b'`' => {
                let quote = c;
                let start = i + 1;
                let mut j = start;
                while j < b.len() && b[j] != quote {
                    if b[j] == b'\\' {
                        j += 1;
                    }
                    j += 1;
                }
                if expect_key && depth == 1 {
                    keys.push(String::from_utf8_lossy(&b[start..j.min(b.len())]).into_owned());
                    expect_key = false;
                }
                i = j + 1;
            }
            b',' if depth == 1 => {
                expect_key = true;
                i += 1;
            }
            b':' if depth == 1 => {
                expect_key = false;
                i += 1;
            }
            _ => {
                if expect_key && depth == 1 && (c.is_ascii_alphabetic() || c == b'_' || c == b'$') {
                    let name = read_ident(b, i);
                    i += name.len();
                    keys.push(name);
                    expect_key = false;
                } else {
                    i += 1;
                }
            }
        }
    }
    keys
}

fn add_export(names: &mut Vec<String>, seen: &mut std::collections::HashSet<String>, name: &str) {
    if is_export_ident(name) && seen.insert(name.to_string()) {
        names.push(name.to_string());
    }
}

/// Read a JS identifier starting at `pos`.
fn read_ident(bytes: &[u8], pos: usize) -> String {
    let mut end = pos;
    while end < bytes.len() {
        let c = bytes[end];
        let ok = c.is_ascii_alphanumeric() || c == b'_' || c == b'$';
        if !ok {
            break;
        }
        end += 1;
    }
    String::from_utf8_lossy(&bytes[pos..end]).into_owned()
}

/// Whether the next non-space token at `pos` is a plain `=` (assignment) rather than `==`/`=>`.
fn next_is_assignment(bytes: &[u8], mut pos: usize) -> bool {
    while pos < bytes.len() && (bytes[pos] == b' ' || bytes[pos] == b'\t') {
        pos += 1;
    }
    pos < bytes.len()
        && bytes[pos] == b'='
        && bytes.get(pos + 1) != Some(&b'=')
        && bytes.get(pos + 1) != Some(&b'>')
}

/// The contents of a leading `"…"`/`'…'` string literal (no escapes handled — export names are
/// plain identifiers in practice).
fn leading_string_literal(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let quote = *bytes.first()?;
    if quote != b'"' && quote != b'\'' {
        return None;
    }
    let rest = &s[1..];
    let end = rest.find(quote as char)?;
    Some(rest[..end].to_string())
}

/// A valid, non-reserved identifier usable as an `export const` name (excludes `default` and
/// the transpiler marker `__esModule`).
fn is_export_ident(name: &str) -> bool {
    if name.is_empty() || name == "default" || name == "__esModule" {
        return false;
    }
    let mut chars = name.chars();
    let first = chars.next().unwrap();
    if !(first.is_ascii_alphabetic() || first == '_' || first == '$') {
        return false;
    }
    if !name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
    {
        return false;
    }
    !is_reserved_word(name)
}

/// ES reserved words that cannot be `export const` binding names.
fn is_reserved_word(name: &str) -> bool {
    matches!(
        name,
        "break"
            | "case"
            | "catch"
            | "class"
            | "const"
            | "continue"
            | "debugger"
            | "default"
            | "delete"
            | "do"
            | "else"
            | "enum"
            | "export"
            | "extends"
            | "false"
            | "finally"
            | "for"
            | "function"
            | "if"
            | "import"
            | "in"
            | "instanceof"
            | "new"
            | "null"
            | "return"
            | "super"
            | "switch"
            | "this"
            | "throw"
            | "true"
            | "try"
            | "typeof"
            | "var"
            | "void"
            | "while"
            | "with"
            | "yield"
            | "let"
            | "static"
            | "await"
    )
}

fn exports_entry(pkg_json: &str) -> Option<ExportTarget> {
    json_field(pkg_json, "exports").and_then(|exports| {
        // A null field disables exports. A null target inside the map blocks resolution.
        if exports.starts_with("null") {
            return None;
        }
        let target = if exports.starts_with('{') {
            json_field(exports, ".").unwrap_or(exports)
        } else {
            exports
        };
        export_target(target, None)
    })
}

fn legacy_entry(pkg_json: &str) -> Option<String> {
    json_string_field(pkg_json, "main").or_else(|| json_string_field(pkg_json, "module"))
}

/// The subpath of a bare specifier, if any: `hono/logger` -> `logger`, `@sc/pkg/a/b` -> `a/b`,
/// and `hono` / `@sc/pkg` (bare package roots) -> `None`.
fn package_subpath(name: &str) -> Option<String> {
    let mut parts = if name.starts_with('@') {
        name.splitn(3, '/')
    } else {
        name.splitn(2, '/')
    };
    parts.next()?; // package (or scope)
    if name.starts_with('@') {
        parts.next()?; // scoped name
    }
    parts.next().map(str::to_string)
}

#[derive(Debug, PartialEq)]
struct ExportPath {
    path: String,
    suffix: String,
}

#[cfg(test)]
impl From<&str> for ExportPath {
    fn from(path: &str) -> Self {
        Self {
            path: path.into(),
            suffix: String::new(),
        }
    }
}

#[derive(Debug, PartialEq)]
enum ExportTarget {
    Path(ExportPath),
    Blocked,
    InvalidSpecifier,
}

/// Exact keys win. For patterns, prefer the longest prefix, then longest suffix.
fn exports_subpath(pkg_json: &str, subpath: &str) -> Option<ExportTarget> {
    let exports = json_field(pkg_json, "exports").filter(|value| value.starts_with('{'))?;
    let request = format!("./{subpath}");
    if let Some(target) = json_field(exports, &request) {
        return export_target(target, None);
    }
    if !exports.contains('*') {
        return None;
    }
    let (_, capture, target) = json_members(exports)
        .filter_map(|member| {
            let (key, value) = parse_string_prefix(member)?;
            let (prefix, suffix) = key.split_once('*')?;
            if !prefix.starts_with("./") || suffix.contains('*') {
                return None;
            }
            let capture = request.strip_prefix(prefix)?.strip_suffix(suffix)?;
            if capture.is_empty() {
                return None;
            }
            let target = value.trim_start().strip_prefix(':')?.trim_start();
            Some(((prefix.len(), suffix.len()), capture, target))
        })
        .max_by_key(|entry| entry.0)?;
    if !valid_export_segments(capture) {
        return Some(ExportTarget::InvalidSpecifier);
    }
    export_target(target, Some(capture))
}

/// Validate package-relative targets before choosing an array alternative.
/// File existence is checked only after a target has been selected.
fn valid_export_path(target: &str) -> bool {
    let Some(path) = target.strip_prefix("./") else {
        return false;
    };
    valid_export_segments(path)
}

fn valid_export_segments(path: &str) -> bool {
    !path.contains('\\')
        && path.split('/').all(|part| {
            // Encoded dot and node_modules segments invalidate an alternative.
            // Defer malformed escapes and encoded separators until finalization.
            let decoded = part
                .contains('%')
                .then(|| decode_url_path(part, true))
                .flatten();
            let segment = decoded.as_deref().unwrap_or(part);
            !matches!(segment, "." | "..") && !segment.eq_ignore_ascii_case("node_modules")
        })
}

/// Visit active conditions and array alternatives in declaration order.
/// A blocked branch skips enclosing conditions up to the next array alternative.
fn export_target(target: &str, capture: Option<&str>) -> Option<ExportTarget> {
    let mut frames = Vec::new();
    let mut next = Some(target);
    let mut blocked = false;
    loop {
        if let Some(value) = next.take() {
            if let Some(path) = parse_string(value) {
                let path = match capture {
                    Some(text) => path.replace('*', text),
                    None => path,
                };
                // Validate the full target before splitting its URL components:
                // invalid segments in the suffix must still reject this alternative.
                if valid_export_path(&path) {
                    // Split before decoding so %23 and %3F stay literal filename characters.
                    let (path, suffix) = split_url_suffix(&path);
                    // Selection is final. An encoded separator is a URL error, not
                    // an invalid alternative that can fall through to another file.
                    return Some(match decode_url_path(path, true) {
                        Some(path) => ExportTarget::Path(ExportPath {
                            path,
                            suffix: suffix.into(),
                        }),
                        None => ExportTarget::InvalidSpecifier,
                    });
                }
                blocked = true;
            } else if value.starts_with('[') || value.starts_with('{') {
                let array = value.starts_with('[');
                let mut members = json_members(value).peekable();
                if array && members.peek().is_none() {
                    blocked = true;
                } else {
                    // Remember a blocked alternative while later entries are tried.
                    frames.push((members, array, false));
                    blocked = false;
                }
            } else {
                blocked = true;
            }
        }
        let Some((members, array, previous)) = frames.last_mut() else {
            return Some(ExportTarget::Blocked);
        };
        if *array {
            *previous |= blocked;
            next = members.next();
        } else if !blocked {
            next = members.find_map(|member| {
                let (key, rest) = parse_string_prefix(member)?;
                if !matches!(key.as_str(), "node" | "import" | "default") {
                    return None;
                }
                Some(rest.trim_start().strip_prefix(':')?.trim_start())
            });
        }
        if next.is_some() {
            blocked = false;
        } else {
            blocked |= *previous;
            frames.pop();
        }
    }
}

/// Direct members of a JSON array or object. A field lookup can return the
/// remainder of the manifest, so stop at the matching closing delimiter.
fn json_members(json: &str) -> impl Iterator<Item = &str> {
    let mut chars = json.char_indices();
    let mut start = 1;
    let mut depth = 0;
    let mut done = !matches!(chars.next(), Some((_, '[' | '{')));
    std::iter::from_fn(move || {
        if done {
            return None;
        }
        while let Some((i, ch)) = chars.next() {
            match ch {
                '"' => {
                    while let Some((_, c)) = chars.next() {
                        match c {
                            '\\' => {
                                chars.next()?;
                            }
                            '"' => break,
                            _ => {}
                        }
                    }
                }
                '[' | '{' => depth += 1,
                ']' | '}' if depth > 0 => depth -= 1,
                ',' | ']' | '}' if depth == 0 => {
                    done = ch != ',';
                    let item = json[start..i].trim();
                    start = i + 1;
                    return (!item.is_empty()).then_some(item);
                }
                _ => {}
            }
        }
        None
    })
}

/// Lexically resolve `.`/`..` without touching the filesystem (the target may not exist yet).
pub(super) fn normalize(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in p.components() {
        match comp {
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::CurDir => {}
            c => out.push(c.as_os_str()),
        }
    }
    out
}

/// A minimal JSON scan for a `"field": "value"` string — enough for the few `package.json` keys
/// we read, without a JSON dependency (the workspace is zero-dep). Matches the field as a *key*
/// (a `"field"` followed by `:`), so it skips occurrences of the same text used as a value — e.g.
/// the `"module"` in `"type": "module"` is not mistaken for a `"module"` key.
fn json_string_field(json: &str, field: &str) -> Option<String> {
    parse_string(json_field(json, field)?)
}

// Only direct members count: repository.type is unrelated to the package type.
fn json_field<'a>(json: &'a str, field: &str) -> Option<&'a str> {
    let mut depth = 0;
    let mut chars = json.char_indices();
    while let Some((i, c)) = chars.next() {
        match c {
            '{' | '[' => depth += 1,
            '}' | ']' => {
                if depth <= 1 {
                    return None;
                }
                depth -= 1;
            }
            '"' => {
                while let Some((end, ch)) = chars.next() {
                    if ch == '\\' {
                        chars.next()?;
                    } else if ch == '"' {
                        if depth == 1 && &json[i + 1..end] == field {
                            if let Some(value) = json[end + 1..].trim_start().strip_prefix(':') {
                                return Some(value.trim_start());
                            }
                        }
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    None
}

/// Parse a JSON string literal from `s` (leading whitespace allowed, then the opening `"`).
fn parse_string(s: &str) -> Option<String> {
    parse_string_prefix(s).map(|(value, _)| value)
}

fn parse_string_prefix(s: &str) -> Option<(String, &str)> {
    let rest = s.trim_start().strip_prefix('"')?;
    let mut out = String::new();
    let mut chars = rest.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => return Some((out, chars.as_str())),
            '\\' => out.push(chars.next()?),
            other => out.push(other),
        }
    }
    None
}

/// A JSON/JS string literal (for embedding an absolute path in generated source).
fn js_string(s: &str) -> String {
    let mut out = String::from('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn absolute_import_without_referrer() {
        let load = make_loader_with_paths(BuiltinModules::default(), ModulePaths::default());
        let file = std::env::temp_dir().join(format!("lumen-absolute-{}.mjs", std::process::id()));
        std::fs::write(&file, "export default 42;").unwrap();
        let path = file.to_string_lossy().replace('\\', "/");
        let url = if cfg!(windows) {
            format!("file:///{path}")
        } else {
            format!("file://{path}")
        };
        for specifier in [&path, &url] {
            for attr in [None, Some("text")] {
                let (_, source) = load(specifier, "", attr).expect("absolute import");
                assert_eq!(source, "export default 42;");
            }
        }
        std::fs::remove_file(file).unwrap();
    }

    #[test]
    fn json_field_scan() {
        assert_eq!(
            json_string_field(r#"{"type":"module"}"#, "type").as_deref(),
            Some("module")
        );
        assert_eq!(
            json_string_field(r#"{ "main" : "lib/i.js" }"#, "main").as_deref(),
            Some("lib/i.js")
        );
        assert_eq!(json_string_field(r#"{"a":1}"#, "type"), None);
    }

    #[test]
    fn json_field_matches_key_not_value() {
        // `"module"` appears first as the *value* of `"type"`, then as a real key. The scan must
        // return the key's value, not choke on the value occurrence (the hono package.json shape).
        let pkg = r#"{ "main": "dist/cjs/index.js", "type": "module", "module": "dist/index.js" }"#;
        assert_eq!(
            json_string_field(pkg, "module").as_deref(),
            Some("dist/index.js")
        );
        assert_eq!(json_string_field(pkg, "type").as_deref(), Some("module"));
    }

    #[test]
    fn pkg_entry_prefers_exports_import_condition() {
        // hono-shaped: `main` is CJS, but the ESM entry lives under exports' `import` condition.
        let pkg = r#"{
            "main": "dist/cjs/index.js",
            "type": "module",
            "module": "dist/index.js",
            "exports": { ".": {
                "types": "./dist/types/index.d.ts",
                "import": "./dist/index.js",
                "require": "./dist/cjs/index.js"
            } }
        }"#;
        assert_eq!(
            exports_entry(pkg),
            Some(ExportTarget::Path("./dist/index.js".into()))
        );
    }

    #[test]
    fn esm_node_condition_respects_manifest_order() {
        let pkg = r#"{"exports":{
            ".":{"types":"./index.d.ts","node":"./server.js","default":"./browser.js"},
            "./first":{"default":"./first.js","node":"./late.js"},
            "./nested":{"node":{"require":"./wrong.cjs","import":"./nested.js"},"default":"./fallback.js"},
            "./skip":{"node":{"require":"./wrong.cjs"},"import":"./import.js"}
        }}"#;
        assert_eq!(
            exports_entry(pkg),
            Some(ExportTarget::Path("./server.js".into()))
        );
        assert_eq!(
            exports_subpath(pkg, "first"),
            Some(ExportTarget::Path("./first.js".into()))
        );
        assert_eq!(
            exports_subpath(pkg, "nested"),
            Some(ExportTarget::Path("./nested.js".into()))
        );
        assert_eq!(
            exports_subpath(pkg, "skip"),
            Some(ExportTarget::Path("./import.js".into()))
        );
    }

    #[test]
    fn esm_null_condition_blocks_siblings_but_not_array_alternatives() {
        let pkg = r#"{"exports":{
            "./blocked":{"node":null,"import":"./fallback.js"},
            "./nested":{"node":{"default":null},"import":"./fallback.js"},
            "./inactive":{"require":null,"import":"./fallback.js"},
            "./skip":{"node":[{"require":"./unused.cjs"}],"import":"./fallback.js"},
            "./array":[{"node":null,"import":"./wrong.js"},{"import":"./next.js"}],
            "./exhausted":{"node":[null,{"require":"./unused.cjs"}],"default":"./wrong.js"},
            "./empty":{"node":[],"default":"./wrong.js"}
        }}"#;
        for key in ["blocked", "nested", "exhausted", "empty"] {
            assert_eq!(
                exports_subpath(pkg, key),
                Some(ExportTarget::Blocked),
                "{key}"
            );
        }
        for key in ["inactive", "skip"] {
            assert_eq!(
                exports_subpath(pkg, key),
                Some(ExportTarget::Path("./fallback.js".into()))
            );
        }
        assert_eq!(
            exports_subpath(pkg, "array"),
            Some(ExportTarget::Path("./next.js".into()))
        );
    }

    #[test]
    fn export_arrays_follow_the_first_matching_alternative() {
        let pkg = r#"{"exports":{
            ".":[{"import":"./entry.mjs","require":"./entry.cjs"},"./fallback.cjs"],
            "./sub":[{"types":"./unused.d.ts"},[{"default":"./a,b].js"}],"./later.js"],
            "./empty":[], "./next":"./next.js"
        }}"#;
        assert_eq!(
            exports_entry(pkg),
            Some(ExportTarget::Path("./entry.mjs".into()))
        );
        assert_eq!(
            exports_subpath(pkg, "sub"),
            Some(ExportTarget::Path("./a,b].js".into()))
        );
        assert_eq!(exports_subpath(pkg, "empty"), Some(ExportTarget::Blocked));
        assert_eq!(
            exports_entry(r#"{"exports":[null,"./fallback.js"]}"#),
            Some(ExportTarget::Path("./fallback.js".into()))
        );
    }

    #[test]
    fn export_patterns_rank_specificity_and_substitute_each_star() {
        let pkg = r#"{"exports":{
            "./*":"./all/*.js",
            "./plugins/*":{"import":{"types":"./types/*.d.ts","default":"./dist/*.mjs"}},
            "./plugins/*.js":"./js/*/copy-*.js",
            "./plugins/exact.js":"./special.js",
            "./plugins/blocked/*":null
        }}"#;
        for (request, expected) in [
            ("plugins/hwb", "./dist/hwb.mjs"),
            ("plugins/nested/hwb", "./dist/nested/hwb.mjs"),
            ("plugins/a.js", "./js/a/copy-a.js"),
            ("plugins/exact.js", "./special.js"),
            ("other", "./all/other.js"),
        ] {
            assert_eq!(
                exports_subpath(pkg, request),
                Some(ExportTarget::Path(expected.into()))
            );
        }
        assert_eq!(
            exports_subpath(pkg, "plugins/blocked/x"),
            Some(ExportTarget::Blocked)
        );
        assert_eq!(
            exports_subpath(pkg, "plugins/../escape"),
            Some(ExportTarget::InvalidSpecifier)
        );
        assert_eq!(
            exports_subpath(pkg, "plugins/node_modules/foo"),
            Some(ExportTarget::InvalidSpecifier)
        );
    }

    #[test]
    fn array_fallback_distinguishes_invalid_missing_and_blocked_targets() {
        let pkg = r#"{"exports":{
            ".":["invalid.js","./fallback.js"],
            "./missing":["./missing.js","./fallback.js"],
            "./blocked":{"node":[null,{"require":"./skip.js"}],"default":"./wrong.js"},
            "./next":[{"node":null,"default":"./wrong.js"},{"import":"./fallback.js"}],
            "./invalid":["../x","./%2e%2e/x","./node_modules/x","./%6eode_modules/x","./fallback.js"],
            "./inactive":{"node":[{"require":"./unused.cjs"}],"import":"./fallback.js"}
        }}"#;
        let fallback = Some(ExportTarget::Path("./fallback.js".into()));
        assert_eq!(exports_entry(pkg), fallback);
        for subpath in ["next", "invalid", "inactive"] {
            assert_eq!(exports_subpath(pkg, subpath), fallback);
        }
        assert_eq!(
            exports_subpath(pkg, "missing"),
            Some(ExportTarget::Path("./missing.js".into()))
        );
        assert_eq!(exports_subpath(pkg, "blocked"), Some(ExportTarget::Blocked));
    }

    #[test]
    fn nested_export_conditions_select_only_supported_branches() {
        let pkg = r#"{ "exports": {
            ".": {
                "require": { "default": "./wrong.cjs" },
                "import": { "types": "./types.d.ts", "default": "./index.js" },
                "default": "./fallback.js"
            },
            "./feature": { "default": { "import": "./feature.js" } },
            "./other": { "import": { "types": "./other.d.ts" }, "default": "./other.js" },
            "./missing": { "require": { "default": "./wrong.cjs" } }
        } }"#;
        assert_eq!(
            exports_entry(pkg),
            Some(ExportTarget::Path("./index.js".into()))
        );
        assert_eq!(
            exports_subpath(pkg, "feature"),
            Some(ExportTarget::Path("./feature.js".into()))
        );
        assert_eq!(
            exports_subpath(pkg, "other"),
            Some(ExportTarget::Path("./other.js".into()))
        );
        assert_eq!(exports_subpath(pkg, "missing"), Some(ExportTarget::Blocked));
    }

    #[test]
    fn absent_and_null_exports_allow_legacy_resolution() {
        for pkg in [
            r#"{"main":"./main.js"}"#,
            r#"{"exports":null,"main":"./main.js"}"#,
        ] {
            assert_eq!(exports_entry(pkg), None);
            assert_eq!(exports_subpath(pkg, "feature"), None);
        }
    }

    #[test]
    fn nested_conditions_preserve_order_and_null_exclusions() {
        let pkg = r#"{"exports":{
            ".":{"import":{"default":"./source.js","import":"./other.js"},"default":"./source.js"},
            "./feature":{"import":{"default":"./source.js","import":"./other.js"}},
            "./blocked":{"import":{"default":null},"default":"./other.js"}
        }}"#;
        assert_eq!(
            exports_entry(pkg),
            Some(ExportTarget::Path("./source.js".into()))
        );
        assert_eq!(exports_subpath(pkg, "feature"), exports_entry(pkg));
        assert_eq!(exports_subpath(pkg, "blocked"), Some(ExportTarget::Blocked));
    }

    #[test]
    fn pkg_entry_exports_string_then_main_then_module() {
        assert_eq!(
            exports_entry(r#"{ "exports": "./e.js", "main": "./m.js" }"#),
            Some(ExportTarget::Path("./e.js".into()))
        );
        assert_eq!(
            legacy_entry(r#"{ "module": "./mod.js", "main": "./m.js" }"#),
            Some("./m.js".into())
        );
        assert_eq!(
            legacy_entry(r#"{ "main": "./m.js" }"#),
            Some("./m.js".into())
        );
        assert_eq!(
            legacy_entry(r#"{ "module": "./mod.js" }"#),
            Some("./mod.js".into())
        );
    }

    #[test]
    fn package_subpath_splits_plain_and_scoped() {
        assert_eq!(package_subpath("hono"), None);
        assert_eq!(package_subpath("hono/logger").as_deref(), Some("logger"));
        assert_eq!(
            package_subpath("hono/dist/x.js").as_deref(),
            Some("dist/x.js")
        );
        assert_eq!(package_subpath("@scope/pkg"), None);
        assert_eq!(package_subpath("@scope/pkg/sub").as_deref(), Some("sub"));
    }

    #[test]
    fn exports_subpath_reads_condition_and_string_forms() {
        // hono-shaped middleware subpath: an object with an `import` condition.
        let pkg = r#"{ "exports": {
            ".": { "import": "./dist/index.js" },
            "./logger": {
                "types": "./dist/types/middleware/logger/index.d.ts",
                "import": "./dist/middleware/logger/index.js",
                "require": "./dist/cjs/middleware/logger/index.js"
            }
        } }"#;
        assert_eq!(
            exports_subpath(pkg, "logger"),
            Some(ExportTarget::Path(
                "./dist/middleware/logger/index.js".into()
            ))
        );
        assert_eq!(exports_subpath(pkg, "cors"), None);
        // Bare-string subpath form.
        assert_eq!(
            exports_subpath(r#"{ "exports": { "./x": "./lib/x.js" } }"#, "x"),
            Some(ExportTarget::Path("./lib/x.js".into()))
        );
    }

    #[test]
    fn package_dir_handles_plain_and_scoped_subpaths() {
        let root = Path::new("/app");
        assert_eq!(
            package_dir(root, "hono"),
            PathBuf::from("/app/node_modules/hono")
        );
        assert_eq!(
            package_dir(root, "hono/dist/index.js"),
            PathBuf::from("/app/node_modules/hono")
        );
        assert_eq!(
            package_dir(root, "@scope/pkg/sub.js"),
            PathBuf::from("/app/node_modules/@scope/pkg")
        );
    }

    #[test]
    fn normalize_dotdot() {
        assert_eq!(
            normalize(Path::new("/a/b/../c/./d")),
            PathBuf::from("/a/c/d")
        );
    }

    #[test]
    fn js_string_escapes() {
        assert_eq!(js_string(r#"a"b\c"#), r#""a\"b\\c""#);
    }
    #[test]
    fn builtin_source_preserves_export_filter_and_escapes_module_name() {
        let source = super::builtin_source(
            "a\"b",
            [
                "readFileSync",
                "_x",
                "$x",
                "default",
                "9bad",
                "bad-name",
                "x\";throw 1;//",
                "λ",
            ],
        );
        assert_eq!(
            source,
            concat!(
                "export let readFileSync;\nexport let _x;\nexport let $x;\n",
                "const __m = globalThis.__esmBuiltin(\"a\\\"b\", __m => {\n",
                "readFileSync = __m[\"readFileSync\"];\n_x = __m[\"_x\"];\n$x = __m[\"$x\"];\n",
                "});\nexport default __m;\n"
            )
        );
    }
}
