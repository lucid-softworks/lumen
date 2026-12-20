//! Package commands run directly on the host, without starting a JS realm.
mod document;
mod install;
mod lockfile;
mod store;
mod version;

use document::{Format, Value};
use std::{collections::BTreeMap, env, fs, path::Path};

pub const USAGE: &str = "lumen-cli install [--frozen-lockfile] [--offline]
       lumen-cli add [-D|--save-dev] <name>[@version] ...
       lumen-cli remove <name> ...";

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
type Dependencies = BTreeMap<String, String>;
const SECTIONS: [&str; 2] = ["dependencies", "devDependencies"];

#[derive(Default)]
struct Graph {
    roots: [Dependencies; 2],
    pins: Dependencies,
    packages: BTreeMap<String, Package>,
}

#[derive(PartialEq)]
struct Package {
    tarball: String,
    integrity: String,
    ranges: Dependencies,
    deps: Dependencies,
}

fn validate_name(name: &str) -> Result<()> {
    let valid = |s: &str| {
        !s.is_empty()
            && !s.starts_with('.')
            && !s.eq_ignore_ascii_case("node_modules")
            && s != "__proto__"
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
    };
    let ok = match name.strip_prefix('@') {
        Some(scoped) => scoped
            .split_once('/')
            .is_some_and(|(a, b)| valid(a) && valid(b)),
        None => valid(name),
    };
    if !ok {
        return Err(format!("invalid package name {name:?}").into());
    }
    Ok(())
}

fn dependencies(value: &Value, key: &str) -> Result<Dependencies> {
    value
        .section(key)?
        .iter()
        .map(|(name, spec)| {
            validate_name(name)?;
            Ok((name.clone(), spec.text()?.to_owned()))
        })
        .collect()
}

fn roots(value: &Value) -> Result<[Dependencies; 2]> {
    value.entries()?;
    Ok([
        dependencies(value, SECTIONS[0])?,
        dependencies(value, SECTIONS[1])?,
    ])
}

fn read(path: &str, format: Format) -> Result<Value> {
    let source = fs::read_to_string(path).map_err(|e| format!("reading {path}: {e}"))?;
    document::parse(&source, format).map_err(|e| format!("invalid {path}: {e}").into())
}

struct Registry {
    base: String,
    offline: bool,
    metadata: BTreeMap<String, Value>,
}

impl Registry {
    fn new(offline: bool) -> Result<Self> {
        let registry =
            env::var("LUMEN_REGISTRY").unwrap_or_else(|_| "https://registry.npmjs.org".into());
        let base = format!("{}/", registry.trim_end_matches('/'));
        let local = base
            .strip_prefix("http://127.0.0.1:")
            .and_then(|s| s.split_once('/'))
            .is_some_and(|(port, _)| port.parse::<u16>().is_ok());
        if !base.starts_with("https://") && !local {
            return Err("expected HTTPS or loopback registry".into());
        }
        Ok(Self {
            base,
            offline,
            metadata: BTreeMap::new(),
        })
    }

    fn select(&mut self, name: &str, range: &str) -> Result<String> {
        if self.offline {
            return Err(format!("offline cache miss for {name}").into());
        }
        if !self.metadata.contains_key(name) {
            let url = format!("{}{}", self.base, name.replace('/', "%2f"));
            let bytes = lumen_web::get_no_redirect(
                &url,
                "application/vnd.npm.install-v1+json, application/json",
            )?;
            self.metadata.insert(
                name.into(),
                document::parse(std::str::from_utf8(&bytes)?, Format::Json)?,
            );
        }
        let doc = &self.metadata[name];
        let versions = &doc["versions"];
        if let Some(tag) = doc["dist-tags"].get(range) {
            let version = tag.text()?;
            if versions.get(version).is_none() {
                return Err(format!("missing {name}@{version}").into());
            }
            return Ok(version.into());
        }
        version::highest(versions.entries()?.iter().map(|(k, _)| k.as_str()), range)
            .map(str::to_owned)
            .map_err(|e| format!("resolving {name}@{range}: {e}").into())
    }

    fn package(&mut self, name: &str, version: &str) -> Result<Package> {
        let doc = self
            .metadata
            .get(name)
            .ok_or_else(|| format!("incomplete lockfile for {name}@{version}"))?;
        let record = &doc["versions"][version];
        let ranges = dependencies(record, "dependencies")?;
        let tarball = record["dist"]["tarball"].text()?.into();
        let integrity = record["dist"]["integrity"].text()?.into();
        let mut deps = Dependencies::new();
        for (child, range) in &ranges {
            deps.insert(child.clone(), self.select(child, range)?);
        }
        Ok(Package {
            tarball,
            integrity,
            ranges,
            deps,
        })
    }

    fn resolve(&mut self, mut graph: Graph, mut old: Graph, frozen: bool) -> Result<Graph> {
        let mut requested = std::mem::take(&mut graph.pins);
        for (name, range) in graph.roots.iter().flatten() {
            if graph.pins.contains_key(name) {
                return Err(format!("duplicate dependency {name}").into());
            }
            let pin = if let Some(fresh) = requested.remove(name) {
                Some(fresh)
            } else if old
                .roots
                .iter()
                .any(|section| section.get(name) == Some(range))
            {
                old.pins.remove(name)
            } else {
                None
            };
            let version = match pin {
                Some(v) => v,
                None if frozen => return Err(format!("missing resolution for {name}").into()),
                None => self.select(name, range)?,
            };
            graph.pins.insert(name.clone(), version);
        }
        let mut pending: Vec<_> = graph.pins.clone().into_iter().collect();
        while let Some((name, version)) = pending.pop() {
            validate_name(&name)?;
            if !version::valid(&version) {
                return Err(format!("invalid version for {name}: {version}").into());
            }
            let id = format!("{name}@{version}");
            if graph.packages.contains_key(&id) {
                continue;
            }
            let pkg = match old.packages.remove(&id) {
                Some(pkg) => pkg,
                None if frozen => return Err(format!("incomplete lockfile for {id}").into()),
                None => self.package(&name, &version)?,
            };
            if !pkg.tarball.starts_with(&self.base) {
                return Err(format!("tarball outside configured registry for {id}").into());
            }
            pending.extend(pkg.deps.clone());
            graph.packages.insert(id, pkg);
        }
        Ok(graph)
    }
}

pub fn run(command: &str, args: impl Iterator<Item = String>) -> Result<()> {
    let install = matches!(command, "install" | "i");
    let add = command == "add";
    let mut dev = false;
    let mut frozen = false;
    let mut offline = false;
    let mut names = Vec::new();
    for arg in args {
        match arg.as_str() {
            "-h" | "--help" => {
                println!("{USAGE}");
                return Ok(());
            }
            "--offline" => offline = true,
            "--frozen-lockfile" if install => frozen = true,
            "-D" | "--save-dev" if add => dev = true,
            _ if install || arg.starts_with('-') => {
                return Err(format!("unexpected argument {arg}").into())
            }
            _ => names.push(arg),
        }
    }
    if !install && names.is_empty() {
        return Err("expected a package name".into());
    }
    let mut manifest = if add && !Path::new("package.json").try_exists()? {
        Value::object()
    } else {
        read("package.json", Format::Json)?
    };
    let mut graph = Graph {
        roots: roots(&manifest)?,
        ..Graph::default()
    };
    let mut registry = Registry::new(offline)?;
    let (source, old) = lockfile::Source::load(&manifest, &registry.base, frozen)?;
    for arg in names {
        let explicit = arg.rsplit_once('@').filter(|(name, _)| !name.is_empty());
        let (name, range) = explicit.unwrap_or((&arg, "latest"));
        validate_name(name)?;
        let [prod, development] = &mut graph.roots;
        let present = prod.remove(name).or(development.remove(name));
        if add {
            if range.is_empty() {
                return Err("empty package version".into());
            }
            let spec = if explicit.is_none() {
                let version = registry.select(name, range)?;
                let spec = format!("^{version}");
                // Keep the dist-tag target even if a newer version matches the saved range.
                graph.pins.insert(name.into(), version);
                spec
            } else {
                graph.pins.remove(name);
                range.into()
            };
            graph.roots[usize::from(dev)].insert(name.into(), spec);
        } else if present.is_none() || explicit.is_some() {
            return Err(format!("not a direct dependency: {arg}").into());
        }
    }
    let changed = old.roots != graph.roots;
    if frozen && changed {
        return Err(format!("package.json differs from {}", source.path).into());
    }
    let graph = registry.resolve(graph, old, frozen)?;
    let mut updates = Vec::new();
    if !frozen && (!install || changed || source.path == lockfile::NATIVE) {
        updates.push((source.path, source.encode(&graph)?));
    }
    if !install {
        for (key, section) in SECTIONS.into_iter().zip(&graph.roots) {
            if !section.is_empty() || manifest.get(key).is_some() {
                manifest.set(key, Value::strings(section))?;
            }
        }
        updates.push(("package.json", manifest.json()));
    }
    install::apply(&graph, offline, updates)?;
    println!("Installed {} packages", graph.packages.len());
    Ok(())
}
