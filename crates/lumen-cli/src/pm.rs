//! Package commands run directly on the host, without starting a JS realm.
mod document;
mod install;
mod lockfile;
mod registry;
mod store;
mod version;

use document::{Format, Value};
use registry::Registry;
use std::{collections::BTreeMap, fs, path::Path};

pub const USAGE: &str = "lumen-cli install [--frozen-lockfile] [--offline]
       lumen-cli add [-D|--save-dev] <name>[@version] ...
       lumen-cli remove <name> ...";

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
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
        let jsr = arg.starts_with("jsr:");
        let arg = arg.strip_prefix("jsr:").unwrap_or(&arg);
        let explicit = arg.rsplit_once('@').filter(|(name, _)| !name.is_empty());
        let (name, range) = explicit.unwrap_or((arg, "latest"));
        validate_name(name)?;
        let [prod, development] = &mut graph.roots;
        let present = prod.remove(name).or(development.remove(name));
        if add {
            if range.is_empty() {
                return Err("empty package version".into());
            }
            let target = if jsr {
                registry::jsr_name(name)?
            } else {
                name.to_owned()
            };
            let spec = if explicit.is_none() {
                let version = registry.latest(&target)?;
                let spec = format!("^{version}");
                // Keep the dist-tag target even if a newer version matches the saved range.
                graph.pins.insert(
                    name.into(),
                    if jsr {
                        format!("{target}@{version}")
                    } else {
                        version
                    },
                );
                spec
            } else {
                graph.pins.remove(name);
                range.into()
            };
            let spec = if jsr {
                match source.path {
                    "pnpm-lock.yaml" | lockfile::NATIVE => format!("jsr:{spec}"),
                    _ => format!("npm:{target}@{spec}"),
                }
            } else {
                spec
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
    if !frozen && (!install || changed || !Path::new(source.path).try_exists()?) {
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
    if install::apply(&graph, offline, updates, &registry.client)? {
        println!("Installed {} packages", graph.packages.len());
    } else {
        println!("Already up to date");
    }
    Ok(())
}
