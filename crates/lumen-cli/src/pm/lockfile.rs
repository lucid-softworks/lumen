//! Read the selected manager's pins and keep original records for edits.
use super::{
    dependencies,
    document::{Format, Value},
    extras::{self, Extras},
    registry, roots, validate_name, Dependencies, Graph, Package, Result, SECTIONS,
};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    path::Path,
};

pub(super) const NATIVE: &str = "lumen.lock";
const PNPM: &str = "pnpm-lock.yaml";
const BUN: &str = "bun.lock";

pub(super) struct Source {
    pub path: &'static str,
    doc: Value,
    records: BTreeMap<String, Value>,
    positions: BTreeMap<String, usize>,
}

pub(super) fn select(manifest: &Value) -> Result<&'static str> {
    let preferred = manifest["packageManager"]
        .text()
        .unwrap_or_default()
        .split('@')
        .next();
    let mut candidates = [
        ("pnpm", PNPM),
        ("bun", BUN),
        ("npm", "npm-shrinkwrap.json"),
        ("npm", "package-lock.json"),
    ];
    candidates.sort_by_key(|(manager, _)| Some(*manager) != preferred);
    for (_, path) in candidates {
        if Path::new(path).try_exists()? {
            return Ok(path);
        }
    }
    if Path::new("bun.lockb").try_exists()? {
        return Err("convert binary bun.lockb to text bun.lock before installing".into());
    }
    Ok(NATIVE)
}

fn native(doc: &Value) -> Result<Graph> {
    doc["pins"].entries()?;
    let mut graph = Graph {
        roots: roots(&doc["roots"])?,
        pins: dependencies(doc, "pins")?,
        packages: BTreeMap::new(),
    };
    for (id, record) in doc["packages"].entries()? {
        record["deps"].entries()?;
        graph.packages.insert(
            id.clone(),
            Package {
                tarball: record["tarball"].text()?.into(),
                integrity: record["integrity"].text()?.into(),
                ranges: dependencies(record, "ranges")?,
                extras: Extras::read(record)?,
                deps: dependencies(record, "deps")?,
            },
        );
    }
    Ok(graph)
}

fn encode_native(graph: &Graph) -> Result<String> {
    let mut root = Value::object();
    for (key, deps) in SECTIONS.into_iter().zip(&graph.roots) {
        root.set(key, Value::strings(deps))?;
    }
    let mut packages = Vec::new();
    for (id, pkg) in &graph.packages {
        let mut entry = Value::object();
        entry.set("integrity", Value::string(&pkg.integrity))?;
        entry.set("tarball", Value::string(&pkg.tarball))?;
        entry.set("ranges", Value::strings(&pkg.ranges))?;
        entry.set("deps", Value::strings(&pkg.deps))?;
        pkg.extras.write(&mut entry, false)?;
        packages.push((id.clone(), entry));
    }
    let mut doc = Value::object();
    doc.set("roots", root)?;
    doc.set("pins", Value::strings(&graph.pins))?;
    doc.set("packages", Value::Object(packages))?;
    Ok(doc.json())
}

type Queue = VecDeque<(String, String, Vec<String>)>;

impl Source {
    pub fn load(
        path: &'static str,
        contents: Option<&str>,
        base: &str,
        frozen: bool,
    ) -> Result<(Self, Graph)> {
        let format = match path {
            PNPM => Format::Pnpm,
            BUN => Format::Bun,
            _ => Format::Json,
        };
        let mut source = Self {
            path,
            doc: Value::object(),
            records: BTreeMap::new(),
            positions: BTreeMap::new(),
        };
        let Some(contents) = contents else {
            if frozen {
                return Err("missing lumen.lock".into());
            }
            return Ok((source, Graph::default()));
        };
        source.doc =
            super::document::parse(contents, format).map_err(|e| format!("invalid {path}: {e}"))?;
        let graph = if path == NATIVE {
            native(&source.doc)
        } else {
            source.positions = source
                .doc
                .section("packages")?
                .iter()
                .enumerate()
                .map(|(i, (k, _))| (k.clone(), i))
                .collect();
            source.import(base, frozen)
        }
        .map_err(|e| format!("invalid {path}: {e}"))?;
        if frozen {
            // A frozen install never re-encodes the original document.
            source.doc = Value::Null;
            source.records.clear();
        }
        source.positions.clear();
        Ok((source, graph))
    }

    // Keep document order for edits, but avoid a linear scan for each
    // candidate along each hoisted dependency's ancestor chain.
    fn record(&self, path: &str) -> Option<&Value> {
        let index = *self.positions.get(path)?;
        Some(&self.doc["packages"].entries().ok()?[index].1)
    }

    fn root_keys(&self) -> (&'static str, &'static str) {
        match self.path {
            PNPM => ("importers", "."),
            BUN => ("workspaces", ""),
            _ => ("packages", ""),
        }
    }
    fn child(&self, parent: &str, name: &str) -> String {
        let prefix = if self.path == BUN {
            ""
        } else {
            "node_modules/"
        };
        if parent.is_empty() {
            format!("{prefix}{name}")
        } else {
            format!("{parent}/{prefix}{name}")
        }
    }

    // Follow the physical ancestor chain for npm and Bun. A hoisted package
    // sees only its own ancestors, not those of the original requester.
    fn lookup(
        &self,
        name: &str,
        reference: &str,
        parents: &[String],
        queue: &mut Queue,
    ) -> Result<String> {
        validate_name(name)?;
        if self.path == PNPM {
            let version = reference.split('(').next().unwrap().to_owned();
            queue.push_back((
                name.into(),
                version.clone(),
                vec![format!("{name}@{reference}")],
            ));
            return Ok(version);
        }
        for n in (0..=parents.len()).rev() {
            let mut chain = parents[..n].to_vec();
            let path = self.child(chain.last().map_or("", String::as_str), name);
            if let Some(record) = self.record(&path) {
                let version = if self.path == BUN {
                    let Value::Array(fields) = record else {
                        return Err("invalid Bun record".into());
                    };
                    let id = fields.first().ok_or("empty Bun record")?.text()?;
                    if let Some(pin) = id.strip_prefix(&format!("{name}@")) {
                        pin.to_owned()
                    } else if id.starts_with("@jsr/") || reference.starts_with("npm:") {
                        id.to_owned()
                    } else {
                        return Err("unsupported Bun package".into());
                    }
                } else {
                    let version = record["version"].text()?;
                    match record["name"].text() {
                        Ok(target) if target != name => {
                            format!("{target}@{version}")
                        }
                        _ => version.to_owned(),
                    }
                };
                chain.push(path);
                queue.push_back((name.into(), version.clone(), chain));
                return Ok(version);
            }
        }
        Err(format!("missing locked package {name}").into())
    }

    fn optional_pin(
        &self,
        name: &str,
        reference: &str,
        parents: &[String],
        queue: &mut Queue,
    ) -> Result<Option<String>> {
        let mut next = Queue::new();
        let Ok(pin) = self.lookup(name, reference, parents, &mut next) else {
            return Ok(None);
        };
        let location = next[0].2.last().unwrap();
        let id = registry::id(name, &pin);
        let Some(record) = self.record(if self.path == PNPM { &id } else { location }) else {
            return Ok(None);
        };
        let meta = match record {
            Value::Array(fields) if self.path == BUN => {
                fields.get(2).ok_or("incomplete Bun record")?
            }
            _ => record,
        };
        if !extras::supported(meta) {
            return Ok(None);
        }
        queue.extend(next);
        Ok(Some(pin))
    }

    fn import(&mut self, base: &str, frozen: bool) -> Result<Graph> {
        let version = &self.doc["lockfileVersion"];
        let supported = match self.path {
            PNPM => version.text()? == "9.0",
            BUN => matches!(version, Value::Literal(v) if matches!(v.as_str(), "0" | "1" | "2")),
            _ => matches!(version, Value::Literal(v) if matches!(v.as_str(), "2" | "3")),
        };
        if !supported {
            return Err("unsupported lockfile version".into());
        }
        let (group, key) = self.root_keys();
        let root = &self.doc[group][key];
        root.entries()?;
        let mut graph = Graph::default();
        let mut queue = Queue::new();
        for (section, requests) in SECTIONS.into_iter().zip(&mut graph.roots) {
            for (name, entry) in root.section(section)? {
                if section == "dependencies" && root["optionalDependencies"].get(name).is_some() {
                    continue;
                }
                if section == "peerDependencies"
                    && (graph.pins.contains_key(name) || extras::optional_peer(root, name))
                {
                    continue;
                }
                let (spec, reference) = if self.path == PNPM {
                    (entry["specifier"].text()?, entry["version"].text()?)
                } else {
                    (entry.text()?, entry.text()?)
                };
                requests.insert(name.clone(), spec.into());
                if section == "optionalDependencies" {
                    if let Some(pin) = self.optional_pin(name, reference, &[], &mut queue)? {
                        graph.pins.insert(name.clone(), pin);
                    }
                } else {
                    graph
                        .pins
                        .insert(name.clone(), self.lookup(name, reference, &[], &mut queue)?);
                }
            }
        }
        let mut seen = BTreeSet::new();
        while let Some((name, version, parents)) = queue.pop_front() {
            let location = parents.last().unwrap();
            if !seen.insert(location.clone()) {
                continue;
            }
            let (name, version) = registry::parts(&name, &version);
            let id = format!("{name}@{version}");
            let record = self
                .record(if self.path == PNPM { &id } else { location })
                .ok_or("missing package record")?;
            let (meta, integrity, url) = match self.path {
                PNPM => (
                    &self.doc["snapshots"][location],
                    &record["resolution"]["integrity"],
                    &record["resolution"]["tarball"],
                ),
                BUN => {
                    let Value::Array(fields) = record else {
                        return Err("invalid Bun record".into());
                    };
                    let [_, url, meta, integrity, ..] = fields.as_slice() else {
                        return Err("incomplete Bun record".into());
                    };
                    (meta, integrity, url)
                }
                _ => (record, &record["integrity"], &record["resolved"]),
            };
            meta.entries()?;
            let filename = name.rsplit('/').next().unwrap();
            let tarball = url
                .text()
                .ok()
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| format!("{base}{name}/-/{filename}-{version}.tgz"));
            let mut ranges = dependencies(meta, "dependencies")?;
            let mut extras = Extras::read(meta)?;
            if self.path == PNPM {
                // Snapshots already include resolved peer edges.
                let declared = Extras::read(record)?;
                extras.peers = declared.peers;
                extras.optional_peers = declared.optional_peers;
            }
            ranges.retain(|name, _| !extras.optional.contains_key(name));
            let mut deps = Dependencies::new();
            for (child, reference) in &ranges {
                deps.insert(
                    child.clone(),
                    self.lookup(child, reference, &parents, &mut queue)?,
                );
            }
            for (child, reference) in &extras.optional {
                if let Some(pin) = self.optional_pin(child, reference, &parents, &mut queue)? {
                    deps.insert(child.clone(), pin);
                }
            }
            if self.path != PNPM {
                for (child, range) in &extras.peers {
                    if deps.contains_key(child) || child == name {
                        continue;
                    }
                    let mut next = Queue::new();
                    let pin = self.lookup(child, range, &parents, &mut next);
                    if extras.optional_peers.contains(child)
                        && !pin.as_ref().is_ok_and(|v| extras::compatible(v, range))
                    {
                        continue;
                    }
                    let pin = pin?;
                    if !extras::compatible(&pin, range) {
                        return Err(
                            format!("incompatible peer {child}@{pin} for {id} ({range})").into(),
                        );
                    }
                    deps.insert(child.clone(), pin);
                    queue.extend(next);
                }
            }
            let package = Package {
                extras,
                tarball,
                integrity: integrity.text()?.into(),
                ranges,
                deps,
            };
            if graph.packages.get(&id).is_some_and(|prev| prev != &package) {
                return Err(format!("conflicting dependency contexts for {id}").into());
            }
            graph.packages.insert(id.clone(), package);
            if !frozen {
                self.records.insert(id, record.clone());
            }
        }
        Ok(graph)
    }

    pub fn encode(mut self, graph: &Graph) -> Result<String> {
        if self.path == NATIVE {
            return encode_native(graph);
        }
        let (group, key) = self.root_keys();
        let npm = group == "packages";
        if self.doc.section("packages")?.len() != self.records.len() + usize::from(npm)
            || (!npm && self.doc.section(group)?.len() != 1)
        {
            return Err(format!(
                "cannot safely rewrite {} with extra packages or workspaces",
                self.path
            )
            .into());
        }
        let mut root = self.doc[group][key].clone();
        for (section, ranges) in SECTIONS.into_iter().zip(&graph.roots) {
            if section == "peerDependencies" {
                continue;
            }
            root.remove(section);
            if ranges.is_empty() {
                continue;
            }
            let entries = if self.path == PNPM {
                let mut entries = Vec::new();
                for (name, range) in ranges {
                    let mut pin = Value::object();
                    pin.set("specifier", Value::string(range))?;
                    let Some(version) = graph.pins.get(name) else {
                        continue;
                    };
                    pin.set("version", Value::string(version))?;
                    entries.push((name.clone(), pin));
                }
                Value::Object(entries)
            } else {
                Value::strings(ranges)
            };
            root.set(section, entries)?;
        }
        if !npm {
            self.doc
                .set(group, Value::Object(vec![(key.into(), root.clone())]))?;
        }
        if self.path == PNPM {
            self.write_pnpm(graph)?;
            return Ok(self.doc.yaml());
        } else {
            let mut packages = self.tree(graph)?;
            if npm {
                if self.doc["lockfileVersion"] == Value::Literal("2".into()) {
                    self.doc.set("dependencies", legacy(&packages)?)?;
                }
                packages.set("", root)?;
            }
            self.doc.set("packages", packages)?;
        }
        Ok(self.doc.json())
    }

    fn write_pnpm(&mut self, graph: &Graph) -> Result<()> {
        if self
            .doc
            .section("snapshots")?
            .iter()
            .any(|(id, _)| !self.records.contains_key(id))
        {
            return Err("cannot safely rewrite pnpm peer snapshots".into());
        }
        let mut packages = Vec::new();
        let mut snapshots = Vec::new();
        for (id, pkg) in &graph.packages {
            let entry = if let Some(record) = self.records.remove(id) {
                record
            } else {
                let mut resolution = Value::object();
                resolution.set("integrity", Value::string(&pkg.integrity))?;
                resolution.set("tarball", Value::string(&pkg.tarball))?;
                let mut record = Value::object();
                record.set("resolution", resolution)?;
                pkg.extras.write(&mut record, false)?;
                record
            };
            packages.push((id.clone(), entry));
            let mut snapshot = self.doc["snapshots"]
                .get(id)
                .cloned()
                .unwrap_or_else(Value::object);
            let (optional, regular): (Dependencies, Dependencies) = pkg
                .deps
                .clone()
                .into_iter()
                .partition(|(n, _)| pkg.extras.optional.contains_key(n));
            if !regular.is_empty() {
                snapshot.set("dependencies", Value::strings(&regular))?;
            }
            if !optional.is_empty() {
                snapshot.set("optionalDependencies", Value::strings(&optional))?;
            }
            snapshots.push((id.clone(), snapshot));
        }
        self.doc.set("packages", Value::Object(packages))?;
        self.doc.set("snapshots", Value::Object(snapshots))
    }

    // Hoist the first version and nest conflicts under their consumer.
    fn tree(&self, graph: &Graph) -> Result<Value> {
        let mut queue = Queue::new();
        for (name, pin) in &graph.pins {
            queue.push_back((name.clone(), pin.clone(), Vec::new()));
        }
        let mut placed = BTreeMap::new();
        'edges: while let Some((name, pin, mut parents)) = queue.pop_front() {
            let id = registry::id(&name, &pin);
            let mut path = self.child("", &name);
            for parent in parents.iter().rev().map(String::as_str).chain([""]) {
                if let Some(existing) = placed.get(&self.child(parent, &name)) {
                    if existing == &id {
                        continue 'edges;
                    }
                    path = self.child(parents.last().ok_or("conflicting root versions")?, &name);
                    break;
                }
            }
            if parents.len() >= 96 {
                return Err("dependency nesting too deep".into());
            }
            if path == self.child("", &name) {
                parents.clear();
            }
            parents.push(path.clone());
            for (child, pin) in &graph.packages[&id].deps {
                queue.push_back((child.clone(), pin.clone(), parents.clone()));
            }
            placed.insert(path, id);
        }
        let mut production = BTreeSet::new();
        let mut pending: Vec<_> = graph.roots[0]
            .keys()
            .chain(graph.roots[2].keys())
            .chain(graph.roots[3].keys())
            .filter_map(|name| graph.pins.get(name).map(|v| (name, v)))
            .collect();
        while let Some((name, pin)) = pending.pop() {
            let id = registry::id(name, pin);
            if production.insert(id.clone()) {
                pending.extend(&graph.packages[&id].deps);
            }
        }
        let mut packages = Vec::new();
        for (path, id) in placed {
            let pkg = &graph.packages[&id];
            let mut entry = if let Some(record) = self.records.get(&id) {
                record.clone()
            } else {
                let mut meta = Value::object();
                if !pkg.ranges.is_empty() {
                    meta.set("dependencies", Value::strings(&pkg.ranges))?;
                }
                pkg.extras.write(&mut meta, self.path == BUN)?;
                if self.path == BUN {
                    Value::Array(vec![
                        Value::string(&id),
                        Value::string(&pkg.tarball),
                        meta,
                        Value::string(&pkg.integrity),
                    ])
                } else {
                    let (target, version) = id.rsplit_once('@').unwrap();
                    if !path.ends_with(target) {
                        meta.set("name", Value::string(target))?;
                    }
                    meta.set("version", Value::string(version))?;
                    meta.set("resolved", Value::string(&pkg.tarball))?;
                    meta.set("integrity", Value::string(&pkg.integrity))?;
                    meta
                }
            };
            if self.path != BUN {
                if production.contains(&id) {
                    entry.remove("dev");
                } else {
                    entry.set("dev", Value::Literal("true".into()))?;
                }
            }
            packages.push((path, entry));
        }
        Ok(Value::Object(packages))
    }
}

// npm v2 stores a second, nested representation for legacy clients.
fn legacy(packages: &Value) -> Result<Value> {
    let mut levels = BTreeMap::<String, Value>::new();
    for (path, record) in packages.entries()?.iter().rev() {
        let (parent, name) = path
            .rsplit_once("node_modules/")
            .ok_or("invalid npm package path")?;
        let mut entry = Value::object();
        for key in ["version", "resolved", "integrity", "dev", "optional"] {
            if let Some(value) = record.get(key) {
                entry.set(key, value.clone())?;
            }
        }
        if let Some(deps) = record.get("dependencies") {
            entry.set("requires", deps.clone())?;
        }
        if let Some(children) = levels.remove(path) {
            entry.set("dependencies", children)?;
        }
        levels
            .entry(parent.trim_end_matches('/').into())
            .or_insert_with(Value::object)
            .set(name, entry)?;
    }
    Ok(levels.remove("").unwrap_or_else(Value::object))
}
