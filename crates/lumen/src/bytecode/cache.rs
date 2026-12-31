//! Portable disk image for small synchronous functions. No native code,
//! inline-cache contents, addresses or Rust discriminants are serialized.
//! An unsupported or invalid image leaves the ordinary compiler available.
use super::{Chunk, Compiler, Function, Op, Pattern, Rc, StatementMap, UpdKind, Value};
use crate::{diagnostics::Locations, value::Props};
use std::cell::OnceCell;

// Single-byte bindings are frequent loop counters and formal parameters.
// Share only immutable ASCII atoms, never engine-specific feedback or values.
thread_local! {
    static ASCII: [OnceCell<Rc<str>>; 128] = const { [const { OnceCell::new() }; 128] };
}

pub(super) fn atom(text: &str) -> Rc<str> {
    match text.as_bytes() {
        [ch] => ASCII.with(|a| a[*ch as usize].get_or_init(|| Rc::from(text)).clone()),
        _ => Rc::from(text),
    }
}

fn update_tag(kind: UpdKind) -> u8 {
    match kind {
        UpdKind::PreInc => 0,
        UpdKind::PreDec => 1,
        UpdKind::PostInc => 2,
        UpdKind::PostDec => 3,
        UpdKind::IncDiscard => 4,
        UpdKind::DecDiscard => 5,
    }
}

fn primitive(out: &mut Vec<u8>, value: &Value) -> Option<()> {
    match value {
        Value::Num(x) => {
            out.push(6);
            out.extend(x.to_le_bytes());
        }
        Value::Bool(v) => out.push(64 + u8::from(*v)),
        Value::Null => out.push(66),
        Value::Str(v) => {
            out.extend([67, u8::try_from(v.len()).ok()?]);
            out.extend(v.as_bytes());
        }
        _ => return None,
    }
    Some(())
}

const SLOTS: usize = 64;
const OPS: usize = 256;
const SIMPLE: &[Op] = &[
    Op::Add,
    Op::Sub,
    Op::Mul,
    Op::Div,
    Op::Mod,
    Op::BitAnd,
    Op::BitOr,
    Op::BitXor,
    Op::Shl,
    Op::Shr,
    Op::UShr,
    Op::Lt,
    Op::Gt,
    Op::Le,
    Op::Ge,
    Op::EqEq,
    Op::NotEq,
    Op::StrictEq,
    Op::StrictNotEq,
    Op::Neg,
    Op::Plus,
    Op::Not,
    Op::BitNot,
    Op::Undef,
    Op::Pop,
    Op::Dup,
    Op::Return,
    Op::ReturnUndef,
    Op::Dup2,
    Op::GetElem,
    Op::SetElem,
    Op::SetElemDrop,
    Op::ToPropKey,
    Op::GetMethodElem,
    Op::Typeof,
    Op::Void,
    Op::ToStr,
    Op::Throw,
];

fn eligible(f: &Function) -> bool {
    !f.is_generator
        && !f.is_async
        && !f.observes_lexical_call_state()
        && f.params.len() <= SLOTS
        && f.params
            .iter()
            .all(|p| !p.rest && p.default.is_none() && matches!(p.pattern, Pattern::Ident(_)))
}

// Disk serialization has already ruled out nested functions and
// activation use. Collect var bindings in source order while proving
// there is no capture, Annex B or destructuring work left to do.
pub(super) fn flat_vars(f: &Function) -> Option<Vec<&str>> {
    use crate::ast::{DeclKind, ForInit, Stmt};
    fn visit<'a>(s: &'a Stmt, vars: &mut Vec<&'a str>) -> Option<()> {
        match s {
            Stmt::VarDecl {
                kind: kind @ (DeclKind::Var | DeclKind::Let | DeclKind::Const),
                decls,
            } => {
                for (p, _) in decls {
                    let Pattern::Ident(name) = p else { return None };
                    if *kind == DeclKind::Var {
                        vars.push(name);
                    }
                }
            }
            Stmt::Expr(_) | Stmt::Return(_) | Stmt::Break(None) | Stmt::Continue(None) => {}
            Stmt::If { cons, alt, .. } => {
                visit(cons, vars)?;
                if let Some(other) = alt {
                    visit(other, vars)?;
                }
            }
            Stmt::Block(b) => {
                for stmt in b {
                    visit(stmt, vars)?;
                }
            }
            Stmt::While { body, .. } | Stmt::DoWhile { body, .. } => visit(body, vars)?,
            Stmt::For { init, body, .. } => {
                match init.as_deref() {
                    Some(ForInit::VarDecl {
                        kind: DeclKind::Var,
                        decls,
                    }) => {
                        for (p, _) in decls {
                            let Pattern::Ident(name) = p else { return None };
                            vars.push(name);
                        }
                    }
                    Some(ForInit::Expr(_)) | None => {}
                    _ => return None,
                }
                visit(body, vars)?;
            }
            _ => return None,
        }
        Some(())
    }
    if f.is_fn_expr {
        return None;
    }
    let mut vars = Vec::new();
    for stmt in f.body.iter() {
        visit(stmt, &mut vars)?;
    }
    Some(vars)
}

pub(crate) fn encode(f: &Function) -> Option<Vec<u8>> {
    if !eligible(f) || f.body.is_empty() || f.body.len() > 64 {
        return None;
    }
    let (c, _) = super::compile_parts(f, &Default::default(), None, true)?;
    if c.slot_names.len() > SLOTS
        || c.names.len() > SLOTS
        || c.ops.len() > OPS
        || !c.cap_inits.is_empty()
        || !c.funcs.is_empty()
        || c.uses_this
        || c.env_this
        || c.arguments_slot.is_some()
        || c.rest_slot.is_some()
        || c.n_params != f.params.len()
        || !verified(&c.ops)
    {
        return None;
    }
    let mut out = Vec::with_capacity(16 + c.ops.len() * 3 + c.slot_names.len() * 4);
    out.extend([c.slot_names.len() as u8, c.names.len() as u8]);
    for s in c.slot_names.iter().chain(&c.names) {
        out.push(u8::try_from(s.len()).ok()?);
        out.extend(s.as_bytes());
    }
    out.extend((c.ops.len() as u16).to_le_bytes());
    for &op in &c.ops {
        use Op::*;
        match op {
            LoadLocal(i) => out.extend([0, i as u8]),
            StoreLocal(i) => out.extend([1, i as u8]),
            UpdateLocal(i, UpdKind::IncDiscard) => out.extend([2, i as u8]),
            UpdateLocal(i, UpdKind::DecDiscard) => out.extend([3, i as u8]),
            GetElemLocal(i) => out.extend([4, i as u8]),
            SetElemLocalDrop(i) => out.extend([5, i as u8]),
            Const(k) => primitive(&mut out, &c.consts[k as usize])?,
            MakeArray(n) if n <= 64 => out.extend([85, n as u8]),
            MakeConstArray(i) => {
                let template = c.array_templates.get(i as usize)?;
                let len = template.length_property()?.value().as_num_opt()? as u8;
                out.extend([86, len]);
                for i in 0..len {
                    primitive(&mut out, &template.get_index(i.into())?.value())?;
                }
            }
            MakeObject(start, n, _) => out.extend([87, start as u8, n as u8]),
            MakeRegExp(body, flags) => out.extend([88, body as u8, flags as u8]),
            UpdateNameCached(n, _, kind) => out.extend([89, n as u8, update_tag(kind)]),
            UpdateProp(n, _, kind) => out.extend([90, n as u8, update_tag(kind)]),
            UpdateElem(kind) => out.extend([91, update_tag(kind)]),
            InstanceOf(_) => out.push(92),
            GenBin(n) if matches!(&*c.names[n as usize], "in" | "**") => out.extend([93, n as u8]),
            LoadNameForCall(n, _) => out.extend([68, n as u8]),
            Call(n, _) | CallWithThis(n, _) | New(n, _) if n <= 32 => out.extend([
                match op {
                    Call(..) => 69,
                    CallWithThis(..) => 70,
                    _ => 71,
                },
                n as u8,
            ]),
            GetMethod(n, _) => out.extend([72, n as u8]),
            SetProp(n, _) => out.extend([73, n as u8]),
            SetElemLocal(i) => out.extend([74, i as u8]),
            ToPropKeyLocal(i) => out.extend([75, i as u8]),
            TypeofName(n) => out.extend([76, n as u8]),
            UpdateLocal(i, kind) => out.extend([
                match kind {
                    UpdKind::PreInc => 77,
                    UpdKind::PreDec => 78,
                    UpdKind::PostInc => 79,
                    UpdKind::PostDec => 80,
                    _ => return None,
                },
                i as u8,
            ]),
            StoreNameCached(n, _) => out.extend([81, n as u8]),
            JumpIfFalsePeek(t) | JumpIfTruePeek(t) | JumpIfNotNullishPeek(t) => {
                out.push(match op {
                    JumpIfFalsePeek(_) => 82,
                    JumpIfTruePeek(_) => 83,
                    _ => 84,
                });
                out.extend((t as u16).to_le_bytes());
            }
            Jump(t) | JumpIfFalse(t) => {
                out.push(if matches!(op, Jump(_)) { 7 } else { 8 });
                out.extend((t as u16).to_le_bytes());
            }
            GetProp(n, _) => out.extend([9, n as u8]),
            GetPropLocal(i, n, _) => out.extend([10, n as u8, i as u8]),
            SetPropDrop(n, _) => out.extend([11, n as u8]),
            SetPropLocalDrop(i, n, _) => out.extend([12, n as u8, i as u8]),
            AppendProp(n, _) => out.extend([13, n as u8]),
            LoadName(n, _) => out.extend([14, n as u8]),
            Tdz(i) => out.extend([15, i as u8]),
            _ => out.push(
                16 + SIMPLE
                    .iter()
                    .position(|v| std::mem::discriminant(v) == std::mem::discriminant(&op))?
                    as u8,
            ),
        }
    }
    if let Some(map) = &c.statements {
        out.extend((map.starts.len() as u16).to_le_bytes());
        for (&pc, &offset) in map.starts.iter().zip(&map.locations.offsets) {
            out.extend((pc as u16).to_le_bytes());
            out.extend(offset.to_le_bytes());
        }
    }
    Some(out)
}

// Record the required stack depth at each instruction. Forward branches
// may carry expression values (ternaries, &&, || and ??). Loop backedges
// must enter an already checked statement with an empty stack.
fn verified(ops: &[Op]) -> bool {
    use Op::*;
    if ops.len() > OPS || !matches!(ops.last(), Some(ReturnUndef)) {
        return false;
    }
    // Stack depth is bounded by 64. One byte per PC keeps the join
    // table small, including when restoring thousands of short bodies.
    let mut incoming = [None::<u8>; OPS];
    let mut next = Some(0u8);
    let mut lexical = 0u64;
    let mut unchecked = 0u64;
    for (pc, &op) in ops.iter().enumerate() {
        if let (Some(a), Some(b)) = (incoming[pc], next) {
            if a != b {
                return false;
            }
        }
        let depth = next.or(incoming[pc]).unwrap_or(0);
        incoming[pc] = Some(depth);
        let depth = depth as usize;
        match op {
            Tdz(i) => lexical |= 1 << i,
            GetElemLocal(i) | SetElemLocalDrop(i) | SetElemLocal(i) | ToPropKeyLocal(i) => {
                unchecked |= 1 << i
            }
            _ => {}
        }
        let (pop, push) = match op {
            LoadLocal(_) | LoadName(..) | GetPropLocal(..) | Const(_) | Undef | TypeofName(_) => {
                (0, 1)
            }
            StoreLocal(_) | StoreNameCached(..) | Pop | Return | Throw | SetPropLocalDrop(..)
            | JumpIfFalse(_) => (1, 0),
            Dup | GetMethod(..) => (1, 2),
            Dup2 => (2, 4),
            GetElemLocal(_)
            | GetProp(..)
            | Neg
            | Plus
            | Not
            | BitNot
            | Typeof
            | Void
            | ToStr
            | ToPropKeyLocal(_)
            | JumpIfFalsePeek(_)
            | JumpIfTruePeek(_)
            | JumpIfNotNullishPeek(_) => (1, 1),
            SetElemLocalDrop(_) | SetPropDrop(..) => (2, 0),
            AppendProp(..) | SetElemDrop => (3, 0),
            SetElem => (3, 1),
            GetMethodElem | ToPropKey => (2, 2),
            LoadNameForCall(..) => (0, 2),
            Call(n, _) | New(n, _) => (n as usize + 1, 1),
            CallWithThis(n, _) => (n as usize + 2, 1),
            Add | Sub | Mul | Div | Mod | BitAnd | BitOr | BitXor | Shl | Shr | UShr | Lt | Gt
            | Le | Ge | EqEq | NotEq | StrictEq | StrictNotEq | GetElem | SetElemLocal(_)
            | SetProp(..) => (2, 1),
            UpdateLocal(_, UpdKind::IncDiscard | UpdKind::DecDiscard)
            | Tdz(_)
            | Jump(_)
            | ReturnUndef => (0, 0),
            UpdateLocal(..) | MakeConstArray(_) | MakeRegExp(..) => (0, 1),
            MakeArray(n) | MakeObject(_, n, _) => (n as usize, 1),
            InstanceOf(_) | GenBin(_) => (2, 1),
            UpdateNameCached(_, _, k) | UpdateProp(_, _, k) | UpdateElem(k) => {
                let pop = match op {
                    UpdateNameCached(..) => 0,
                    UpdateProp(..) => 1,
                    _ => 2,
                };
                (
                    pop,
                    usize::from(!matches!(k, UpdKind::IncDiscard | UpdKind::DecDiscard)),
                )
            }
            _ => return false,
        };
        if depth < pop {
            return false;
        }
        let after = depth - pop + push;
        if after > 64 {
            return false;
        }
        let after = after as u8;
        if let Jump(t)
        | JumpIfFalse(t)
        | JumpIfFalsePeek(t)
        | JumpIfTruePeek(t)
        | JumpIfNotNullishPeek(t) = op
        {
            let t = t as usize;
            if t >= ops.len()
                || t == pc
                || (t < pc && (!matches!(op, Jump(_)) || after != 0))
                || incoming[t].is_some_and(|d| d != after)
            {
                return false;
            }
            incoming[t] = Some(after);
        }
        if matches!(op, Return | ReturnUndef | Throw) && after != 0 {
            return false;
        }
        next = (!matches!(op, Jump(_) | Return | ReturnUndef | Throw)).then_some(after);
    }
    lexical & unchecked == 0
}

struct Reader<'a>(&'a [u8]);
impl<'a> Reader<'a> {
    fn take<const N: usize>(&mut self) -> Option<[u8; N]> {
        let (head, rest) = self.0.split_first_chunk()?;
        self.0 = rest;
        Some(*head)
    }
    fn byte(&mut self) -> Option<u8> {
        Some(self.take::<1>()?[0])
    }
    fn word(&mut self) -> Option<u16> {
        Some(u16::from_le_bytes(self.take()?))
    }
    fn text(&mut self) -> Option<&'a str> {
        let len = self.byte()?;
        let (s, rest) = self.0.split_at_checked(len as usize)?;
        self.0 = rest;
        std::str::from_utf8(s).ok()
    }
    fn primitive(&mut self, tag: u8) -> Option<Value> {
        match tag {
            6 => Some(Value::Num(f64::from_le_bytes(self.take()?))),
            64 | 65 => Some(Value::Bool(tag == 65)),
            66 => Some(Value::Null),
            67 => Some(Value::Str(self.text()?.into())),
            _ => None,
        }
    }

    fn update(&mut self) -> Option<UpdKind> {
        Some(match self.byte()? {
            0 => UpdKind::PreInc,
            1 => UpdKind::PreDec,
            2 => UpdKind::PostInc,
            3 => UpdKind::PostDec,
            4 => UpdKind::IncDiscard,
            5 => UpdKind::DecDiscard,
            _ => return None,
        })
    }

    fn index(&mut self, bound: usize) -> Option<u16> {
        let i = self.byte()?;
        ((i as usize) < bound).then_some(i.into())
    }
}

// The proof belongs to one immutable cloned inode. Keys are exact byte
// ranges within that clone. No proof survives replacement or a fallback
// read. The value also records the capacity for *fresh* feedback cells.
#[cfg(lumen_reflink)]
#[derive(Default, Debug)]
pub(crate) struct Proofs(std::cell::RefCell<crate::fasthash::FastMap<(u32, u32), usize>>);

pub(super) fn restore(
    f: &Function,
    bytes: &crate::snapshot::Bytes,
    range: std::ops::Range<usize>,
) -> Option<Rc<Chunk>> {
    let image = bytes.get(range.clone())?;
    #[cfg(lumen_reflink)]
    if let crate::snapshot::Bytes::Mapped(map, offset) = bytes {
        // Mappings are bounded by MAX_ENTRY (64 MiB).
        let key = ((offset + range.start) as u32, (offset + range.end) as u32);
        let proofs = &map.proofs.0;
        let known = proofs.borrow().get(&key).copied();
        let chunk = decode(f, image, known)?;
        if known.is_none() && proofs.borrow().len() < 4096 {
            proofs.borrow_mut().insert(key, chunk.caches.len());
        }
        return Some(chunk);
    }
    load(f, image)
}

pub(super) fn load(f: &Function, image: &[u8]) -> Option<Rc<Chunk>> {
    decode(f, image, None)
}

fn decode(f: &Function, image: &[u8], verified_capacity: Option<usize>) -> Option<Rc<Chunk>> {
    if !eligible(f) {
        return None;
    }
    let mut r = Reader(image);
    let slots = r.byte()? as usize;
    let names = r.byte()? as usize;
    if slots < f.params.len() || slots > SLOTS || names > SLOTS {
        return None;
    }
    let mut c = Compiler {
        n_params: f.params.len(),
        ..Compiler::default()
    };
    if let Some(capacity) = verified_capacity {
        c.caches.reserve_exact(capacity);
    }
    c.slot_names.reserve_exact(slots);
    for i in 0..slots {
        let name = r.text()?;
        if i < c.n_params && !matches!(&f.params[i].pattern, Pattern::Ident(id) if id==name) {
            return None;
        }
        c.slot_names.push(atom(name));
    }
    // Literal keys occupy contiguous ranges, including duplicates.
    // Preserve each index exactly as the compiler emitted it.
    c.names.reserve_exact(names);
    for _ in 0..names {
        c.names.push(atom(r.text()?));
    }
    let count = r.word()? as usize;
    if count > OPS {
        return None;
    }
    c.ops.reserve(count);
    for _ in 0..count {
        use Op::*;
        let tag = r.byte()?;
        let op = match tag {
            0 => LoadLocal(r.index(slots)?),
            1 => StoreLocal(r.index(slots)?),
            2 => UpdateLocal(r.index(slots)?, UpdKind::IncDiscard),
            3 => UpdateLocal(r.index(slots)?, UpdKind::DecDiscard),
            4 => GetElemLocal(r.index(slots)?),
            5 => SetElemLocalDrop(r.index(slots)?),
            6 | 64..=67 => Const(c.const_idx(r.primitive(tag)?)),
            7 => Jump(r.word()?.into()),
            8 => JumpIfFalse(r.word()?.into()),
            9..=13 => {
                let n = u32::from(r.index(names)?);
                let site = c.new_cache(n);
                match tag {
                    9 => GetProp(n, site),
                    10 => GetPropLocal(r.index(slots)?, n, site),
                    11 => SetPropDrop(n, site),
                    12 => SetPropLocalDrop(r.index(slots)?, n, site),
                    _ => AppendProp(n, site),
                }
            }
            14 => {
                let n = u32::from(r.index(names)?);
                LoadName(n, c.new_name_cache(n))
            }
            15 => Tdz(r.index(slots)?),
            85 => MakeArray(r.index(65)?),
            86 => {
                let len = r.byte()? as usize;
                if !(1..=Props::INLINE_CAPACITY).contains(&len) {
                    return None;
                }
                let mut values = Vec::with_capacity(len);
                for _ in 0..len {
                    let tag = r.byte()?;
                    values.push(r.primitive(tag)?);
                }
                let index = c.array_templates.len() as u32;
                c.array_templates
                    .push(Props::packed_array_from_values(values.into_iter()));
                MakeConstArray(index)
            }
            87 => {
                let start = r.byte()? as usize;
                let n = r.byte()? as usize;
                let keys = c.names.get(start..start + n)?;
                if keys.iter().any(|k| k.starts_with('#')) {
                    return None;
                }
                // Every site gets a fresh template, or generic insertion
                // for duplicate keys. Never deserialize a template ID.
                let site = super::object_literal::template(&mut c.obj_maps, keys);
                MakeObject(start as u32, n as u16, site)
            }
            88 => MakeRegExp(r.index(names)?.into(), r.index(names)?.into()),
            89 | 90 => {
                let n = r.index(names)?.into();
                let kind = r.update()?;
                if tag == 89 {
                    UpdateNameCached(n, c.new_name_cache(n), kind)
                } else {
                    UpdateProp(n, c.new_cache(n), kind)
                }
            }
            91 => UpdateElem(r.update()?),
            92 => InstanceOf(c.new_single_cache()),
            93 => {
                let n = r.index(names)?;
                if !matches!(&*c.names[n as usize], "in" | "**") {
                    return None;
                }
                GenBin(n.into())
            }
            68 | 81 => {
                let n = u32::from(r.index(names)?);
                let site = c.new_name_cache(n);
                if tag == 68 {
                    LoadNameForCall(n, site)
                } else {
                    StoreNameCached(n, site)
                }
            }
            69..=71 => {
                let argc = r.index(33)?;
                match tag {
                    69 => Call(argc, c.new_call_cache()),
                    70 => CallWithThis(argc, c.new_call_cache()),
                    _ => New(argc, c.new_construct_cache()),
                }
            }
            72 | 73 => {
                let n = u32::from(r.index(names)?);
                let site = c.new_cache(n);
                if tag == 72 {
                    GetMethod(n, site)
                } else {
                    SetProp(n, site)
                }
            }
            74 => SetElemLocal(r.index(slots)?),
            75 => ToPropKeyLocal(r.index(slots)?),
            76 => TypeofName(r.index(names)?.into()),
            77..=80 => UpdateLocal(
                r.index(slots)?,
                match tag {
                    77 => UpdKind::PreInc,
                    78 => UpdKind::PreDec,
                    79 => UpdKind::PostInc,
                    _ => UpdKind::PostDec,
                },
            ),
            82 => JumpIfFalsePeek(r.word()?.into()),
            83 => JumpIfTruePeek(r.word()?.into()),
            84 => JumpIfNotNullishPeek(r.word()?.into()),
            _ => *SIMPLE.get((tag - 16) as usize)?,
        };
        c.ops.push(op);
    }
    // Only stack/control-flow validation is invariant. Signature, operand
    // ranges, source locations and allocation limits are always checked.
    if verified_capacity.is_none() && !verified(&c.ops) {
        return None;
    }
    if let Some(loc) = &f.body.locations {
        let n = r.word()? as usize;
        if n > count {
            return None;
        }
        let mut map = StatementMap {
            locations: Locations::nested(&loc.file),
            starts: Vec::with_capacity(n),
        };
        for _ in 0..n {
            let pc = r.word()? as usize;
            let offset = u32::from_le_bytes(r.take()?);
            if pc >= count
                || map.starts.last().is_some_and(|&prev| prev >= pc)
                || offset as usize > loc.file.end
            {
                return None;
            }
            map.mark(pc, offset);
        }
        c.statements = Some(Box::new(map));
    }
    if !r.0.is_empty() {
        return None;
    }
    let chunk = super::finish_chunk(c, 0, f);
    // Avoid materializing the AST for the optional recursive-call
    // recognizer. Calls use the ordinary freshly allocated cache sites.
    let _ = chunk.self_rec.set(None);
    Some(Rc::new(chunk))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::Stmt;
    #[test]
    fn rejects_bad_literal_shapes_and_update_tags() {
        let body = crate::compile_cache::parse("function f(){}", false)
            .ok()
            .unwrap();
        let Stmt::FuncDecl(f) = &body[0] else {
            panic!()
        };
        // Zero slots and names. A literal, Return, ReturnUndef.
        for op in [
            &[85, 1][..],
            &[86, 0],
            &[86, 255],
            &[86, 1, 68],
            &[87, 1, 0],
            &[87, 0, 1],
            &[88, 0, 0],
            &[89, 0, 0],
            &[91, 6],
            &[93, 0],
        ] {
            let mut image = vec![0, 0, 3, 0];
            image.extend(op);
            image.extend([42, 43]);
            assert!(load(f, &image).is_none(), "{op:?}");
        }
    }

    #[test]
    fn rejects_invalid_instructions_and_control_flow() {
        let body = crate::compile_cache::parse("function f(x){return x;}", false)
            .ok()
            .unwrap();
        let Stmt::FuncDecl(f) = &body[0] else {
            panic!()
        };
        let mut bytes = encode(f).unwrap();
        assert!(load(f, &bytes).is_some());
        for len in 0..bytes.len() {
            assert!(load(f, &bytes[..len]).is_none());
        }
        let start = bytes.len() - 4;
        for (index, tag) in [(0, 255), (1, 1), (0, 16)] {
            let mut bad = bytes.clone();
            bad[start + index] = tag;
            assert!(load(f, &bad).is_none());
        }
        bytes.push(0);
        assert!(load(f, &bytes).is_none());
        use Op::*;
        for ops in [
            vec![Jump(3), ReturnUndef],
            vec![LoadLocal(0), Jump(2), ReturnUndef],
            vec![LoadLocal(0), Pop, Jump(1), ReturnUndef],
            vec![Tdz(1), LoadLocal(0), GetElemLocal(1), Return, ReturnUndef],
            vec![JumpIfFalse(1), ReturnUndef],
            vec![Undef, JumpIfTruePeek(3), Pop, ReturnUndef],
            vec![Undef, CallWithThis(0, 0), Return, ReturnUndef],
            vec![Undef, New(1, 0), Return, ReturnUndef],
            vec![Undef, JumpIfFalsePeek(5), Pop, ReturnUndef],
            vec![Tdz(1), Undef, ToPropKeyLocal(1), Pop, ReturnUndef],
        ] {
            assert!(!verified(&ops));
        }
    }
}
