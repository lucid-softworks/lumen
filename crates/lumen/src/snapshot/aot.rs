//! Standalone executable payloads. Only this format includes compiled functions.
//! Ordinary snapshots and the disk parse cache never install executable code.
mod lowering;
use super::*;
use crate::fasthash::FastMap;
use crate::interpreter::{Completion as Flow, Env, Interp};
use crate::value::Value;
use crate::{
    modules::{dep_map_key, file_url_from_path, module_dependency_specifiers},
    Completion, Engine,
};
use std::collections::HashMap;

pub type Body = fn(
    &mut crate::interpreter::Interp,
    &crate::interpreter::Env,
    &[Stmt],
) -> Result<crate::value::Value, crate::interpreter::Abrupt>;

// Every linked body retains its full entry for construction and dynamic scopes.
// The optional entry consumes a strict call's receiver and arguments directly.
pub type Direct = fn(&mut Interp, &Env, &Value, &[Value]) -> Flow;
pub type Entry = (Body, Option<Direct>);

pub type Operation<T> = fn(&mut Interp, &T, &Env) -> Flow;

/// Rust symbols are supplied by the linker, never deserialized from the image.
pub struct Code {
    pub bodies: &'static [Entry],
    pub statements: &'static [Operation<Stmt>],
    pub expressions: &'static [Operation<Expr>],
}

/// Immutable roots keep all operands alive, including the script wrapper after
/// main returns. Addresses are identity keys only and are never dereferenced.
/// Continuations entered by runtime protocols (e.g. iterator close or a field
/// initializer) can therefore call the preselected code for an operand.
#[derive(Default)]
pub(crate) struct LinkedProgram {
    roots: Vec<Rc<Vec<Stmt>>>,
    #[cfg(test)]
    pub(crate) interpreted: Cell<usize>,
    pub(crate) statements: FastMap<*const Stmt, Operation<Stmt>>,
    pub(crate) expressions: FastMap<*const Expr, Operation<Expr>>,
}

#[derive(Default)]
pub(super) struct Operands {
    pub statements: Vec<*const Stmt>,
    pub expressions: Vec<*const Expr>,
}

impl LinkedProgram {
    fn link(roots: Vec<Rc<Vec<Stmt>>>, code: &Code) -> R<Self> {
        // Use the exact same postorder as code generation, after operands have
        // reached their permanent addresses. This walk writes no snapshot bytes.
        let mut walk = Writer::new(None);
        walk.operands = Some(Operands::default());
        for root in &roots {
            enc_stmts(&mut walk, root);
        }
        let nodes = walk.operands.unwrap();
        if walk.failed
            || nodes.statements.len() != code.statements.len()
            || nodes.expressions.len() != code.expressions.len()
        {
            return Err("invalid native operation table".into());
        }
        Ok(Self {
            roots,
            #[cfg(test)]
            interpreted: Cell::new(0),
            statements: nodes
                .statements
                .into_iter()
                .zip(code.statements.iter().copied())
                .collect(),
            expressions: nodes
                .expressions
                .into_iter()
                .zip(code.expressions.iter().copied())
                .collect(),
        })
    }
}

pub(crate) use lowering::Generator;

fn write_body(out: &mut Writer, body: &[Stmt], portable: bool) -> R<()> {
    let mut writer = Writer::new(Some(usize::MAX));
    writer.aot = true;
    writer.portable = portable;
    writer.native = out.native.take();
    let mut writer = write_script(writer, body).ok_or("AOT nesting limit exceeded")?;
    out.native = writer.native.take();
    out.imports = writer.imports;
    if let Some(gen) = &mut out.native {
        let id = gen.add(body);
        out.uv(id as u64);
    }
    let bytes = writer.buf;
    out.uv(bytes.len() as u64);
    out.bytes(&bytes);
    Ok(())
}

fn read_body(r: &mut Reader, tier: crate::bytecode::Tier) -> R<(Rc<Vec<Stmt>>, Option<Body>)> {
    let native = r.native;
    let entry = match native {
        Some(table) => Some(
            table
                .get(usize::try_from(r.uv()?).map_err(|_| "invalid native index")?)
                .ok_or("invalid native entry index")?
                .0,
        ),
        None => None,
    };
    let bytes = r.string_bytes()?;
    let (pos, end, roots) = decode_header(bytes, None)?;
    let body = decode_reader(Reader {
        native,
        buf: &bytes[..end],
        pos,
        roots: &roots,
        depth: 0,
        source: None,
        aot: Some(tier),
    })?;
    Ok((Rc::new(body), entry))
}

impl Engine {
    /// Collect literal require calls using the snapshot walk, including nested bodies.
    pub fn commonjs_requires(wrapper: &str) -> R<Vec<String>> {
        let body = crate::parser::parse_script(wrapper, false)
            .map_err(|e| format!("{} (line {})", e.message, e.line))?;
        let mut writer = Writer::new(Some(usize::MAX));
        writer.requires = Some(Vec::new());
        let writer = write_script(writer, &body).ok_or("AOT nesting limit exceeded")?;
        Ok(writer.requires.unwrap())
    }

    /// The original entry path for process.argv and relative resolution.
    pub fn aot_entry(bytes: &[u8]) -> R<&str> {
        Reader {
            buf: bytes,
            pos: 0,
            depth: 0,
            source: None,
            roots: &[],
            native: None,
            aot: None,
        }
        .str_slice()
    }

    /// Compile a script or a static ESM graph in a fresh realm without evaluating it.
    pub fn compile_aot(
        &mut self,
        key: &str,
        source: &str,
        esm: bool,
        portable: bool,
    ) -> R<Vec<u8>> {
        self.compile_graph(key, source, esm, portable, None)
            .map(|v| v.0)
    }

    pub(crate) fn compile_graph(
        &mut self,
        key: &str,
        source: &str,
        esm: bool,
        portable: bool,
        native: Option<Generator>,
    ) -> R<(Vec<u8>, Option<Generator>)> {
        let mut out = Writer::new(None);
        out.native = native;
        out.str(key);
        out.bool(esm);
        let mut graph = Vec::new();
        let mut edges = Vec::new();
        if esm {
            if let Err(e) = self.interp.parse_and_register(key, Some(source.to_owned())) {
                return Err(self.aot_error(crate::interpreter::abrupt_value(e)));
            }
            self.interp.collect_graph(key, &mut graph);
        } else {
            let body = crate::parser::parse_script(source, false)
                .map_err(|e| format!("{} (line {})", e.message, e.line))?;
            write_body(&mut out, &body, portable)?;
            self.collect_imports(key, &mut out, &mut graph, &mut edges);
        }
        // Dynamic edges add records without making them eager dependencies.
        let mut cursor = 0;
        while cursor < graph.len() {
            let name = graph[cursor].clone();
            cursor += 1;
            let rec = &self.interp.module_recs[&name];
            out.bool(true);
            out.str(&name);
            write_body(&mut out, &rec.body, portable)?;
            for (spec, attr) in module_dependency_specifiers(&rec.body) {
                out.str(&rec.resolved[&dep_map_key(&spec, attr.as_deref())]);
            }
            self.collect_imports(&name, &mut out, &mut graph, &mut edges);
        }
        out.bool(false);
        out.uv(edges.len() as u64);
        for (from, spec, to) in edges {
            out.str(&from);
            out.str(&spec);
            out.str(&to);
        }
        Ok((out.buf, out.native))
    }

    fn collect_imports(
        &mut self,
        from: &str,
        out: &mut Writer,
        graph: &mut Vec<String>,
        edges: &mut Vec<(String, String, String)>,
    ) {
        let Some(loader) = self.interp.module_loader.clone() else {
            return;
        };
        let mut seen = std::collections::HashSet::new();
        for spec in std::mem::take(&mut out.imports) {
            if !seen.insert(spec.clone()) {
                continue;
            }
            // Optional dependencies can be absent. Leave their rejection to import()
            // and discard partially registered graphs if a transitive edge failed.
            let Some((key, source)) = loader(&spec, from, None) else {
                continue;
            };
            if self.interp.parse_and_register(&key, Some(source)).is_err() {
                self.interp.module_recs.retain(|k, _| graph.contains(k));
                self.interp.modules.retain(|k, _| graph.contains(k));
                continue;
            }
            self.interp.collect_graph(&key, graph);
            edges.push((from.to_owned(), spec, key));
        }
    }

    fn aot_error(&mut self, e: crate::value::Value) -> String {
        match self.describe_throw(e) {
            Completion::Throw { name, message } if !name.is_empty() => format!("{name}: {message}"),
            Completion::Throw { message, .. } => message,
            _ => unreachable!(),
        }
    }

    /// Execute a same-build image. Return the ESM entry key for settlement checks.
    pub fn eval_aot(&mut self, bytes: &[u8]) -> R<Option<String>> {
        self.eval_graph(bytes, None)
    }

    pub fn eval_graph(&mut self, bytes: &[u8], code: Option<&Code>) -> R<Option<String>> {
        let native = code.map(|c| c.bodies);
        let mut roots = Vec::new();
        let mut r = Reader {
            native,
            buf: bytes,
            pos: 0,
            depth: 0,
            source: None,
            roots: &[],
            aot: None,
        };
        let key = r.str()?;
        let tier = self.interp.tier;
        let mut required = Vec::new();
        let script = if r.bool()? {
            required.push(key.clone());
            None
        } else {
            let script = read_body(&mut r, tier)?;
            if code.is_some() {
                roots.push(script.0.clone());
            }
            Some(script)
        };
        let restored_paths: Rc<std::cell::RefCell<HashMap<String, String>>> = Default::default();
        let mut resolver_installed = false;
        while r.bool()? {
            let name = r.str()?;
            if self.interp.module_recs.contains_key(&name) {
                return Err("duplicate AOT module".into());
            }
            if let Some((path, _)) = name.split_once('\0') {
                if !resolver_installed {
                    let prev = self.interp.module_path_resolver.take();
                    let map = restored_paths.clone();
                    self.interp.module_path_resolver = Some(Rc::new(move |key| {
                        map.borrow()
                            .get(key)
                            .cloned()
                            .or_else(|| prev.as_ref().and_then(|f| f(key)))
                    }));
                    resolver_installed = true;
                }
                restored_paths
                    .borrow_mut()
                    .insert(name.clone(), path.to_owned());
            }
            let (body, entry) = read_body(&mut r, tier)?;
            if code.is_some() {
                roots.push(body.clone());
            }
            let mut resolved = HashMap::new();
            let mut deps = Vec::new();
            for (spec, attr) in module_dependency_specifiers(&body) {
                let canon = r.str()?;
                if spec != "<module source>" && !deps.contains(&canon) {
                    deps.push(canon.clone());
                }
                resolved.insert(dep_map_key(&spec, attr.as_deref()), canon);
            }
            required.extend(deps.iter().cloned());
            self.interp.register_body(&name, body, resolved, deps);
            self.interp.module_recs.get_mut(&name).unwrap().native = entry;
        }
        let mut imports = HashMap::<String, HashMap<String, String>>::new();
        for _ in 0..r.count()? {
            let from = r.str()?;
            let spec = r.str()?;
            let to = r.str()?;
            required.push(to.clone());
            // Dynamic imports are recorded by module key, which may carry a `\0<suffix>`.
            // The runtime asks with the encoded file:// URL of the filesystem path (see
            // file_url_from_path), so strip any suffix before deriving the URL key.
            let raw_from = from.split_once('\0').map_or(from.as_str(), |(p, _)| p);
            if let Some(url) = file_url_from_path(raw_from) {
                imports
                    .entry(url)
                    .or_default()
                    .insert(spec.clone(), to.clone());
            }
            imports.entry(from).or_default().insert(spec, to);
        }
        if r.pos != bytes.len()
            || required
                .iter()
                .any(|k| !self.interp.module_recs.contains_key(k))
        {
            return Err("invalid AOT graph".into());
        }
        if let Some(code) = code {
            let program = LinkedProgram::link(roots, code)?;
            let current = self
                .interp
                .linked_program
                .get_or_insert_with(Default::default);
            current.roots.extend(program.roots);
            current.statements.extend(program.statements);
            current.expressions.extend(program.expressions);
        }
        if !imports.is_empty() {
            let loader = self.interp.module_loader.take();
            self.interp.module_loader = Some(Rc::new(move |spec, from, attr| {
                if attr.is_none() {
                    let key = if from.starts_with("file://") {
                        from.split(['?', '#']).next().unwrap_or(from)
                    } else {
                        from
                    };
                    if let Some(to) = imports.get(key).and_then(|m| m.get(spec)) {
                        return Some((to.clone(), String::new()));
                    }
                }
                loader.as_ref()?(spec, from, attr)
            }));
        }
        if let Some((body, entry)) = script {
            self.set_import_base(&key);
            let result = self.interp.run_program_with_entry(&body, entry);
            self.interp.finish_agent_turn();
            return result.map(|_| None).map_err(|e| self.aot_error(e));
        }
        // Registration is idempotent. The entry already exists, so no source is parsed.
        self.interp
            .load_module(&key, "")
            .map_err(|e| self.aot_error(crate::interpreter::abrupt_value(e)))?;
        Ok(Some(key))
    }
}

#[cfg(all(test, feature = "embed"))]
mod tests {
    use super::*;
    use crate::value::Value;

    // Enter via the same indirect edges used by JS protocols. Deliberately do
    // no inlining here so a missed link is visible even if JS results agree.
    fn entry(c: &mut Interp, env: &Env, body: &[Stmt]) -> Flow {
        for stmt in body {
            c.exec_stmt(stmt, env)?;
        }
        Ok(Value::Undefined)
    }

    #[test]
    fn nested_operands_never_enter_the_interpreter() {
        let mut engine = Engine::new();
        let (_, image) = engine
            .native_source(
                "main.mjs",
                r#"
            class Base { value = 6 * 7; }
            class Child extends Base {}
            async function make(x = new Child()) { return await x.value; }
            const first = await make();
            const second = await make();
            if (first + second !== 84) throw 0;
        "#,
                true,
            )
            .unwrap();
        let code = Code {
            bodies: &[(entry as Body, None); 4],
            statements: &[
                Interp::op_stmt_class_decl,
                Interp::op_stmt_expr,
                Interp::op_stmt_class_decl,
                Interp::op_stmt_return,
                Interp::op_stmt_func_decl,
                Interp::op_stmt_var_decl,
                Interp::op_stmt_var_decl,
                Interp::op_stmt_throw,
                Interp::op_stmt_if,
            ],
            expressions: &[
                Interp::op_expr_num,
                Interp::op_expr_num,
                Interp::op_expr_binary,
                Interp::op_expr_ident,
                Interp::op_expr_super,
                Interp::op_expr_ident,
                Interp::op_expr_call,
                Interp::op_expr_ident,
                Interp::op_expr_new,
                Interp::op_expr_ident,
                Interp::op_expr_member,
                Interp::op_expr_await,
                Interp::op_expr_ident,
                Interp::op_expr_call,
                Interp::op_expr_await,
                Interp::op_expr_ident,
                Interp::op_expr_call,
                Interp::op_expr_await,
                Interp::op_expr_ident,
                Interp::op_expr_ident,
                Interp::op_expr_binary,
                Interp::op_expr_num,
                Interp::op_expr_binary,
                Interp::op_expr_num,
            ],
        };
        let mut target = Engine::new();
        target.eval_graph(&image.unwrap(), Some(&code)).unwrap();
        assert!(matches!(target.module_namespace("main.mjs"), Ok(Some(_))));
        let misses = || {
            target
                .interp
                .linked_program
                .as_ref()
                .unwrap()
                .interpreted
                .get()
        };
        assert_eq!(misses(), 0);
        // A separate source evaluation must still take the dynamic path.
        target.eval("1+2", false).unwrap();
        assert!(
            target
                .interp
                .linked_program
                .as_ref()
                .unwrap()
                .interpreted
                .get()
                > 0
        );
    }
}
