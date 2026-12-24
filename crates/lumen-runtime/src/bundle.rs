//! Single-file application bundles. Resolve modules once by their canonical path.
//! No application code runs during discovery or emission.
use crate::{describe_error, esm, esm::js_string_literal as quote, Engine, Value};
use std::collections::HashMap;
use std::fmt::Write;
use std::path::{Path, PathBuf};

#[derive(Default)]
struct Graph {
    ids: HashMap<PathBuf, usize>,
    paths: Vec<PathBuf>,
    stripper: Option<(Engine, Value)>,
}

pub fn bundle(entries: &[String]) -> Result<String, String> {
    if entries.is_empty() {
        return Err("expected at least one entry".into());
    }
    let mut graph = Graph::default();
    let mut out = String::from(include_str!("bundle.js"));
    out.push_str("([");
    for entry in entries {
        let id = graph.add(Path::new(entry))?;
        write!(out, "{id},").unwrap();
    }
    out.push_str("],[\n");
    // A worklist also handles cycles without recursing on the Rust stack.
    let mut id = 0;
    while id < graph.paths.len() {
        let path = graph.paths[id].clone();
        graph
            .emit(&path, &mut out)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        id += 1;
    }
    out.push_str("],typeof require === 'function' ? require : undefined);\n");
    Ok(out)
}

impl Graph {
    fn add(&mut self, file: &Path) -> Result<usize, String> {
        if let Some(id) = self.ids.get(file) {
            return Ok(*id);
        }
        let path = file
            .canonicalize()
            .map_err(|e| format!("{}: {e}", file.display()))?;
        Ok(*self.ids.entry(path.clone()).or_insert_with(|| {
            self.paths.push(path);
            self.paths.len() - 1
        }))
    }

    fn resolve(&mut self, dir: &Path, spec: &str) -> Result<String, String> {
        if spec.starts_with("node:")
            || spec.starts_with("bun:")
            || matches!(
                spec,
                "bun"
                    | "assert"
                    | "assert/strict"
                    | "buffer"
                    | "child_process"
                    | "cluster"
                    | "console"
                    | "crypto"
                    | "dgram"
                    | "diagnostics_channel"
                    | "dns"
                    | "dns/promises"
                    | "domain"
                    | "events"
                    | "fs"
                    | "fs/promises"
                    | "http"
                    | "http2"
                    | "https"
                    | "module"
                    | "net"
                    | "os"
                    | "path"
                    | "path/posix"
                    | "path/win32"
                    | "perf_hooks"
                    | "process"
                    | "querystring"
                    | "readline"
                    | "readline/promises"
                    | "stream"
                    | "stream/promises"
                    | "stream/web"
                    | "string_decoder"
                    | "timers"
                    | "timers/promises"
                    | "tls"
                    | "tty"
                    | "url"
                    | "util"
                    | "util/types"
                    | "v8"
                    | "vm"
                    | "worker_threads"
                    | "zlib"
                    | "async_hooks"
            )
        {
            return Ok(quote(spec));
        }
        let path = if spec.starts_with('.') || Path::new(spec).is_absolute() {
            let base = esm::normalize(&dir.join(spec));
            esm::resolve_file_or_dir(&base).or_else(|| {
                let base = if base.is_dir() {
                    base.join("index")
                } else {
                    base
                };
                [".ts", ".tsx", ".mts", ".cts"].iter().find_map(|ext| {
                    let mut name = base.as_os_str().to_owned();
                    name.push(ext);
                    let path = PathBuf::from(name);
                    path.is_file().then_some(path)
                })
            })
        } else {
            esm::resolve_tsconfig_path(spec, dir)
                .or_else(|| esm::resolve_node_modules(spec, dir).map(|p| p.0))
        }
        .ok_or_else(|| format!("cannot resolve {spec:?}"))?;
        self.add(&path).map(|id| id.to_string())
    }

    fn strip(&mut self, source: String) -> Result<String, String> {
        // Load just Lumen's existing eraser, lazily, without installing host APIs
        // or launching a thread pool for a build.
        if self.stripper.is_none() {
            let mut engine = Engine::new();
            let strip = engine
                .eval_value(concat!(
                    include_str!("../../lumen-node/src/js/typescript_strip.js"),
                    "\n__lumenStripTypeScriptTypes;"
                ))
                .map_err(|e| e.message)?
                .map_err(|e| describe_error(engine.ctx(), &e))?;
            self.stripper = Some((engine, strip));
        }
        let (engine, strip) = self.stripper.as_mut().unwrap();
        let value = engine
            .call_function(strip, Value::Undefined, &[Value::from_string(source)])
            .map_err(|e| describe_error(engine.ctx(), &e))?;
        match value {
            Value::Str(text) => Ok(text.to_string()),
            _ => Err("TypeScript transform failed".into()),
        }
    }

    fn emit(&mut self, path: &Path, out: &mut String) -> Result<(), String> {
        let dir = path.parent().ok_or("missing directory")?;
        let ext = path.extension().and_then(|s| s.to_str()).unwrap_or("");
        let mut source = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
        if ext == "json" {
            source = format!("module.exports = JSON.parse({});", quote(&source));
        } else if source.starts_with("#!") {
            source.drain(..source.find(['\n', '\r']).unwrap_or(source.len()));
        }
        if matches!(ext, "jsx" | "tsx") {
            source = esm::transform_jsx(path, &source)?;
        }
        let parse = |src: &str| {
            let cjs = || {
                let factory =
                    format!("function(exports,require,module,__filename,__dirname){{\n{src}\n}}");
                let requires = Engine::commonjs_requires(&format!("({factory})"))?;
                Ok::<_, String>((factory, Vec::new(), Vec::new(), Some(requires)))
            };
            if matches!(ext, "json" | "cjs" | "cts") {
                return cjs();
            }
            let automatic = !matches!(ext, "mjs" | "mts" | "tsx" | "jsx");
            match Engine::bundle_module(src, automatic) {
                Ok(Some((factory, deps, lazy))) => Ok((factory, deps, lazy, None)),
                Ok(None) => cjs(),
                Err(error) if automatic => cjs().map_err(|_| error),
                Err(error) => Err(error),
            }
        };
        let (factory, deps, lazy, requires) = if matches!(ext, "ts" | "tsx" | "mts" | "cts") {
            match Engine::strip_simple_annotations(&source).and_then(|s| parse(&s).ok()) {
                Some(parsed) => parsed,
                None => parse(&self.strip(source)?)?,
            }
        } else {
            parse(&source)?
        };
        write!(
            out,
            "[{},{},{factory},",
            quote(path.to_str().ok_or("non-UTF-8 path")?),
            quote(dir.to_str().ok_or("non-UTF-8 path")?)
        )
        .unwrap();
        for list in [deps, lazy] {
            out.push('[');
            for spec in list {
                write!(out, "{},", self.resolve(dir, &spec)?).unwrap();
            }
            out.push_str("],");
        }
        if let Some(specs) = requires {
            out.push('{');
            for spec in specs {
                write!(out, "[{}]:{},", quote(&spec), self.resolve(dir, &spec)?).unwrap();
            }
            out.push('}');
        } else {
            out.push_str("null");
        }
        out.push_str("],\n");
        Ok(())
    }
}
