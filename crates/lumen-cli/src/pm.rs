//! Package commands run directly on the host, without starting a JS realm.
mod document;
mod extras;
mod install;
#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
mod linux;
mod lockfile;
mod plan;
mod pool;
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
const SECTIONS: [&str; 4] = [
    "dependencies",
    "devDependencies",
    "optionalDependencies",
    "peerDependencies",
];

#[derive(Default)]
struct Graph {
    roots: [Dependencies; 4],
    pins: Dependencies,
    packages: BTreeMap<String, Package>,
}

impl Graph {
    fn optional(&self, parent: Option<&str>, name: &str) -> bool {
        match parent {
            Some(id) => self.packages[id].extras.optional.contains_key(name),
            None => self.roots[2].contains_key(name),
        }
    }
}

#[derive(Clone, PartialEq)]
struct Package {
    tarball: String,
    integrity: String,
    ranges: Dependencies,
    deps: Dependencies,
    extras: extras::Extras,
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

fn roots(value: &Value) -> Result<[Dependencies; 4]> {
    value.entries()?;
    let mut prod = dependencies(value, SECTIONS[0])?;
    let dev = dependencies(value, SECTIONS[1])?;
    let optional = dependencies(value, SECTIONS[2])?;
    prod.retain(|name, _| !optional.contains_key(name));
    let mut peers = dependencies(value, SECTIONS[3])?;
    peers.retain(|name, _| {
        !prod.contains_key(name)
            && !dev.contains_key(name)
            && !optional.contains_key(name)
            && !extras::optional_peer(value, name)
    });
    Ok([prod, dev, optional, peers])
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
    let path = lockfile::select(&manifest)?;
    let contents = if Path::new(path).try_exists()? {
        Some(fs::read_to_string(path)?)
    } else {
        None
    };
    let store = store::root()?;
    if install {
        if let Some(lock) = &contents {
            let key = plan::key(&graph.roots, &registry, path, lock);
            if let Ok((count, pins)) = plan::load(
                &store.join("graphs").join(&key),
                &key,
                registry.workers.files,
            ) {
                if install::attach(&store, &key, &pins, Vec::new())? {
                    println!("Installed {count} packages");
                } else {
                    println!("Already up to date");
                }
                return Ok(());
            }
        }
    }
    let (source, old) = lockfile::Source::load(path, contents.as_deref(), &registry.base, frozen)?;
    if add {
        let mut implicit = Vec::new();
        for arg in &names {
            let name = arg.strip_prefix("jsr:").unwrap_or(arg);
            if name
                .rsplit_once('@')
                .is_some_and(|(prefix, _)| !prefix.is_empty())
            {
                continue;
            }
            validate_name(name)?;
            implicit.push(if arg.starts_with("jsr:") {
                registry::jsr_name(name)?
            } else {
                name.to_owned()
            });
        }
        registry.prefetch_latest(implicit.into_iter())?;
    }
    for arg in names {
        let jsr = arg.starts_with("jsr:");
        let arg = arg.strip_prefix("jsr:").unwrap_or(&arg);
        let explicit = arg.rsplit_once('@').filter(|(name, _)| !name.is_empty());
        let (name, range) = explicit.unwrap_or((arg, "latest"));
        validate_name(name)?;
        let [prod, development, optional, peers] = &mut graph.roots;
        let present = prod
            .remove(name)
            .or(development.remove(name))
            .or(optional.remove(name));
        if add {
            peers.remove(name);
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
    let mut build = install::Build::new(&store)?;
    let graph = build.resolve(&store, &mut registry, graph, old, frozen)?;
    let mut updates = Vec::new();
    if !frozen && (!install || changed || build.resolved_new_packages() || contents.is_none()) {
        updates.push((source.path, source.encode(&graph)?));
    }
    if !install {
        // Editing install requests must leave the package’s public peer declarations intact.
        for (key, section) in SECTIONS.into_iter().take(3).zip(&graph.roots) {
            if !section.is_empty() || manifest.get(key).is_some() {
                manifest.set(key, Value::strings(section))?;
            }
        }
        updates.push(("package.json", manifest.json()));
    }
    let lock = updates
        .iter()
        .find(|(name, _)| *name == path)
        .map(|(_, data)| data.as_str())
        .or(contents.as_deref())
        .ok_or("missing lockfile")?;
    let key = plan::key(&graph.roots, &registry, path, lock);
    build.publish(&store, &key, &graph, registry.workers, offline)?;
    if install::attach(&store, &key, &graph.pins, updates)? {
        println!("Installed {} packages", graph.packages.len());
    } else {
        println!("Already up to date");
    }
    Ok(())
}
