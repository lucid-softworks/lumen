//! Lower restricted Fetch handlers into an immutable expression tree. The reactor
//! may evaluate it only while the owning realm is asleep. Any operation that
//! could call user code, throw, or require coercion deopts the entire request
//! before committing anything to the socket.
use super::{build_response, guards, reactor::Request, ServerRegistry};
use lumen_host::{Ctx, HostExpr as E, HostFunctionPlan, Value};
use std::borrow::Cow;
use std::sync::{Arc, Mutex};

// None disables native dispatch. A successful execution increments the count
// under the same lock that closes the idle interval.
type Gate = Arc<Mutex<Option<u64>>>;

#[derive(Clone)]
pub(super) struct Candidate {
    handler: Value,
    gate: Gate,
}

pub fn prepare_server_guards(ctx: &mut Ctx) {
    guards::capture(ctx);
}

pub struct Permit<'a> {
    ctx: &'a mut Ctx,
    active: Vec<(Candidate, Vec<(String, i8)>)>,
}

impl Drop for Permit<'_> {
    fn drop(&mut self) {
        for (candidate, updates) in &self.active {
            let count = candidate.gate.lock().unwrap().take().unwrap();
            if count != 0 && !updates.is_empty() {
                // Nothing can access the realm between extraction and this
                // point. Never silently lose an already acknowledged update.
                assert!(self
                    .ctx
                    .host_apply_updates(&candidate.handler, updates, count));
            }
        }
    }
}

fn extract(ctx: &mut Ctx, handler: &Value) -> Option<HostFunctionPlan> {
    let response = guards::response(ctx)?;
    let headers = ctx.host_global_data("Headers")?;
    ctx.host_function_plan(handler, &[("Response", &response), ("Headers", &headers)])
}

/// Close the gates and publish captured writes before resuming JS, including
/// when a timeout, worker cancellation or a fallback wakes the event loop.
#[must_use]
pub fn enable_idle_servers(ctx: &mut Ctx) -> Permit<'_> {
    let mut active = Vec::new();
    let candidates: Vec<_> = ctx
        .host_mut::<ServerRegistry>()
        .into_iter()
        .flat_map(|reg| reg.servers.values())
        .filter_map(|s| s.candidate.clone())
        .collect();
    if !candidates.is_empty() && guards::valid(ctx) {
        // Two closures can capture the same slot. Let only one reactor write
        // per idle interval, so the ordering of updates is unambiguous.
        let mut writing = false;
        for candidate in candidates {
            let Some(plan) = extract(ctx, &candidate.handler) else {
                continue;
            };
            if !plan.updates.is_empty() {
                if writing {
                    continue;
                }
                writing = true;
            }
            *candidate.gate.lock().unwrap() = Some(0);
            active.push((candidate, plan.updates));
        }
    }
    Permit { ctx, active }
}

pub(super) fn install(
    ctx: &mut Ctx,
    id: u64,
    handler: &Value,
) -> Option<impl Fn(&Request<'_>, &mut Vec<u8>) -> bool + Send + 'static> {
    let plan = Plan::compile(extract(ctx, handler)?)?;
    if !guards::valid(ctx) {
        return None;
    }
    let gate = Arc::new(Mutex::new(None));
    let entry = ctx.host_mut::<ServerRegistry>()?.servers.get_mut(&id)?;
    entry.candidate = Some(Candidate {
        handler: handler.clone(),
        gate: gate.clone(),
    });
    let trace = std::env::var_os("LUMEN_TRACE_HTTP").is_some();
    let first = std::sync::atomic::AtomicBool::new(true);
    Some(move |req: &Request<'_>, out: &mut Vec<u8>| {
        let mut active = gate.lock().unwrap();
        let Some(count) = active.as_mut() else {
            return false;
        };
        if *count == u64::MAX || plan.execute(req, out).is_none() {
            return false;
        }
        *count += 1;
        if trace && first.swap(false, std::sync::atomic::Ordering::Relaxed) {
            eprintln!("Lumen.serve executed compiled handler");
        }
        true
    })
}

// Mutable lists live only for this request. Atoms carry indices so aliases
// share mutations, while a get() result remains a snapshot of the old value.
#[derive(Default)]
struct Fields(Vec<(String, String)>);

impl Fields {
    fn get(&self, name: &str) -> Option<&str> {
        self.0
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    fn write(&mut self, name: &str, value: &str, append: bool) -> Option<()> {
        let value = value.trim_matches([' ', '\t', '\r', '\n']);
        if value.len() > 65536 || !value.bytes().all(|b| matches!(b, b'\t' | b' '..=b'~')) {
            return None;
        }
        if let Some((key, old)) = self
            .0
            .iter_mut()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
        {
            if append {
                if old.len() + value.len() + 2 > 65536 {
                    return None;
                }
                old.push_str(if name.eq_ignore_ascii_case("cookie") {
                    "; "
                } else {
                    ", "
                });
                old.push_str(value);
            } else {
                name.clone_into(key);
                value.clone_into(old);
            }
        } else {
            self.0.push((name.into(), value.into()));
        }
        Some(())
    }
}

struct Plan {
    bindings: Vec<E>,
    body: E,
    status: u16,
    headers: Vec<(String, String)>,
    header_local: Option<usize>,
}

fn simple_key(key: &str) -> bool {
    key != "__proto__"
        && key.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

fn fields_ok(fields: &[(String, E)]) -> bool {
    fields.len() <= 64
        && fields
            .iter()
            .enumerate()
            .all(|(i, (key, _))| simple_key(key) && !fields[..i].iter().any(|(k, _)| k == key))
}

// Keep handlers with unsupported operations on the regular accept loop. The
// evaluator additionally checks receiver types and values for each request.
fn supported(e: &E) -> bool {
    match e {
        E::Arg(0) | E::Local(_) | E::Str(_) | E::Bool(_) | E::Null => true,
        E::Member(obj, name) => {
            supported(obj)
                && (!matches!(**obj, E::Arg(0)) || matches!(name.as_str(), "method" | "headers"))
        }
        E::New(c, args) => matches!(&**c, E::Global(name) if name=="Headers") && args.is_empty(),
        E::Call(c, args) => {
            let E::Member(obj, method) = &**c else {
                return false;
            };
            if !supported(obj) {
                return false;
            }
            match (method.as_str(), args.as_slice()) {
                ("get", [E::Str(name)]) => crate::valid_header_name(name),
                ("set" | "append", [E::Str(name), value]) => {
                    crate::valid_header_name(name)
                        && supported(value)
                        && ![
                            "connection",
                            "content-length",
                            "transfer-encoding",
                            "upgrade",
                            "set-cookie",
                        ]
                        .iter()
                        .any(|field| name.eq_ignore_ascii_case(field))
                }
                _ => false,
            }
        }
        E::Await(call) => matches!(&**call, E::Call(c,args) if args.is_empty()
            && matches!(&**c, E::Member(obj, key) if key == "json" && supported(obj))),
        E::Add(a, b) | E::StrictEq(a, b) | E::And(a, b) => supported(a) && supported(b),
        E::Cond(c, t, f) => supported(c) && supported(t) && supported(f),
        _ => false,
    }
}

impl Plan {
    fn compile(f: HostFunctionPlan) -> Option<Self> {
        let response = |e: &E| matches!(e,E::Global(name) if name=="Response");
        let (json, args) = match f.result {
            E::New(c, args) if response(&c) => (false, args),
            E::Call(c, args) if matches!(&*c,E::Member(base,key) if response(base) && key=="json") => {
                (true, args)
            }
            _ => return None,
        };
        let mut args = args.into_iter();
        let body = args.next()?;
        match &body {
            E::Object(fields)
                if json && fields_ok(fields) && fields.iter().all(|(_, v)| supported(v)) =>
            {
                ()
            }
            E::Object(_) => return None,
            _ if json || !supported(&body) => return None,
            _ => (),
        }
        if !f.bindings.iter().all(supported) {
            return None;
        }
        let mut status = 200;
        let mut headers = Vec::new();
        let mut header_local = None;
        if let Some(init) = args.next() {
            let E::Object(fields) = init else { return None };
            if args.next().is_some() || !fields_ok(&fields) {
                return None;
            }
            for (k, v) in fields {
                match (k.as_str(), v) {
                    ("headers", E::Local(i)) => header_local = Some(i),
                    ("status", E::Num(n))
                        if n.fract() == 0.
                            && (200. ..=599.).contains(&n)
                            && !matches!(n as u16, 204 | 205 | 304) =>
                    {
                        status = n as u16
                    }
                    ("headers", E::Object(pairs)) if fields_ok(&pairs) => {
                        for (name, value) in pairs {
                            let E::Str(value) = value else { return None };
                            if !value.bytes().all(|b| matches!(b, b' '..=b'~'))
                                || value.trim() != value
                                || headers
                                    .iter()
                                    .any(|(k, _): &(String, String)| k.eq_ignore_ascii_case(&name))
                            {
                                return None;
                            }
                            match name.to_ascii_lowercase().as_str() {
                                "connection" if !value.eq_ignore_ascii_case("keep-alive") => {
                                    return None
                                }
                                "transfer-encoding" | "upgrade" | "content-length" => return None,
                                _ => headers.push((name, value)),
                            }
                        }
                    }
                    _ => return None,
                }
            }
        }
        if !headers
            .iter()
            .any(|(k, _)| k.eq_ignore_ascii_case("content-type"))
        {
            headers.push(("content-type".into(), "text/plain;charset=UTF-8".into()));
        }
        Some(Self {
            header_local,
            bindings: f.bindings,
            body,
            status,
            headers,
        })
    }

    fn execute(&self, req: &Request<'_>, out: &mut Vec<u8>) -> Option<()> {
        let mut env = Env {
            fields: Vec::new(),
            req,
            locals: Vec::with_capacity(self.bindings.len()),
            json: None,
        };
        for binding in &self.bindings {
            let value = env.eval(binding)?;
            env.locals.push(value);
        }
        let body = if let E::Object(fields) = &self.body {
            let mut text = String::from("{");
            for (i, (key, e)) in fields.iter().enumerate() {
                if i != 0 {
                    text.push(',')
                }
                text.push('"');
                text.push_str(key);
                text.push_str("\":");
                match env.eval(e)? {
                    Atom::Text(s) if s.bytes().all(|b| b >= 32 && !matches!(b, b'"' | b'\\')) => {
                        text.push('"');
                        text.push_str(&s);
                        text.push('"');
                    }
                    Atom::Bool(b) => text.push_str(if b { "true" } else { "false" }),
                    Atom::Null => text.push_str("null"),
                    _ => return None,
                }
                if text.len() > 65536 {
                    return None;
                }
            }
            text.push('}');
            Cow::Owned(text)
        } else {
            let Atom::Text(s) = env.eval(&self.body)? else {
                return None;
            };
            s
        };
        let headers = if let Some(local) = self.header_local {
            let Atom::Fields(i) = env.locals.get(local)? else {
                return None;
            };
            let fields = env.fields.get_mut(*i)?;
            if fields.get("content-type").is_none() {
                fields.0.extend_from_slice(&self.headers);
            }
            &fields.0
        } else {
            &self.headers
        };
        *out = build_response(self.status, "", headers, body.as_bytes(), req.keep_alive);
        Some(())
    }
}

#[derive(Clone)]
enum Atom<'a> {
    Fields(usize),
    Undefined,
    Req,
    Headers,
    Json,
    Text(Cow<'a, str>),
    Bool(bool),
    Null,
}
struct Env<'a> {
    fields: Vec<Fields>,
    req: &'a Request<'a>,
    locals: Vec<Atom<'a>>,
    json: Option<Vec<(&'a str, &'a str)>>,
}

impl<'a> Env<'a> {
    fn eval(&mut self, e: &'a E) -> Option<Atom<'a>> {
        use Atom::*;
        Some(match e {
            E::Arg(0) => Req,
            E::Local(i) => self.locals.get(*i)?.clone(),
            E::Str(s) => Text(Cow::Borrowed(s)),
            E::Bool(b) => Bool(*b),
            E::Null => Null,
            E::Member(obj, k) => match self.eval(obj)? {
                Req if k == "headers" => Headers,
                Req if k == "method" => Text(Cow::Borrowed(self.req.method)),
                Json => Text(Cow::Borrowed(
                    self.json
                        .as_ref()?
                        .iter()
                        .rev()
                        .find(|(name, _)| *name == k)?
                        .1,
                )),
                _ => return None,
            },
            E::New(c, args) if matches!(&**c,E::Global(n) if n=="Headers") && args.is_empty() => {
                self.fields.push(Default::default());
                Fields(self.fields.len() - 1)
            }
            E::Call(c, args) => {
                let E::Member(obj, k) = &**c else { return None };
                let receiver = self.eval(obj)?;
                if let Fields(i) = receiver {
                    return match (k.as_str(), args.as_slice()) {
                        ("get", [E::Str(key)]) => Some(
                            self.fields[i]
                                .get(key)
                                .map(|v| Text(Cow::Owned(v.into())))
                                .unwrap_or(Null),
                        ),
                        ("set" | "append", [E::Str(key), value]) => {
                            let text = match self.eval(value)? {
                                Text(s) => s,
                                Null => Cow::Borrowed("null"),
                                Bool(b) => Cow::Borrowed(if b { "true" } else { "false" }),
                                _ => return None,
                            };
                            self.fields[i].write(key, &text, k == "append")?;
                            Some(Undefined)
                        }
                        _ => None,
                    };
                }
                let [E::Str(key)] = args.as_slice() else {
                    return None;
                };
                if k != "get" || !matches!(receiver, Headers) {
                    return None;
                }
                let mut values = self
                    .req
                    .headers
                    .iter()
                    .filter(|(n, _)| n.eq_ignore_ascii_case(key));
                let Some((_, first)) = values.next() else {
                    return Some(Null);
                };
                let mut value = Cow::Borrowed(*first);
                for (_, other) in values {
                    value
                        .to_mut()
                        .push_str(if key.eq_ignore_ascii_case("cookie") {
                            "; "
                        } else {
                            ", "
                        });
                    value.to_mut().push_str(other);
                }
                Text(value)
            }
            E::Await(inner) => {
                let E::Call(c, args) = &**inner else {
                    return None;
                };
                let E::Member(obj, k) = &**c else { return None };
                if !args.is_empty()
                    || k != "json"
                    || self.json.is_some()
                    || !matches!(self.eval(obj)?, Req)
                {
                    return None;
                }
                self.json = Some(parse_record(self.req.body)?);
                Json
            }
            E::Add(a, b) => {
                let (Text(mut x), Text(y)) = (self.eval(a)?, self.eval(b)?) else {
                    return None;
                };
                if x.len() + y.len() > 65536 {
                    return None;
                }
                x.to_mut().push_str(&y);
                Text(x)
            }
            E::StrictEq(a, b) => Bool(match (self.eval(a)?, self.eval(b)?) {
                (Text(x), Text(y)) => x == y,
                (Bool(x), Bool(y)) => x == y,
                (Null, Null) => true,
                (Null | Text(_) | Bool(_), Null | Text(_) | Bool(_)) => false,
                _ => return None,
            }),
            E::And(a, b) => match self.eval(a)? {
                Bool(true) => self.eval(b)?,
                Bool(false) => Bool(false),
                _ => return None,
            },
            E::Cond(c, t, f) => match self.eval(c)? {
                Bool(b) => self.eval(if b { t } else { f })?,
                _ => return None,
            },
            _ => return None,
        })
    }
}

// Accept only complete JSON records of unescaped ASCII strings. Other JSON,
// including malformed input, is parsed by the original Request.json method.
fn parse_record(bytes: &[u8]) -> Option<Vec<(&str, &str)>> {
    fn ws(s: &str) -> &str {
        s.trim_start_matches([' ', '\t', '\r', '\n'])
    }
    fn string(s: &str) -> Option<(&str, &str)> {
        let (value, tail) = ws(s).strip_prefix('"')?.split_once('"')?;
        value
            .bytes()
            .all(|b| matches!(b, b' '..=b'~') && b != b'\\')
            .then_some((value, ws(tail)))
    }
    let mut input = ws(std::str::from_utf8(bytes).ok()?).strip_prefix('{')?;
    let mut fields = Vec::new();
    loop {
        let (k, rest) = string(input)?;
        let (v, rest) = string(rest.strip_prefix(':')?)?;
        fields.push((k, v));
        if let Some(tail) = rest.strip_prefix('}') {
            return ws(tail).is_empty().then_some(fields);
        }
        input = rest.strip_prefix(',')?;
    }
}
