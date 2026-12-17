use super::*;
use crate::jit_ir::Cfg;
mod calls;
mod ops;
mod reduce;

struct Emitter<'a> {
    a: Asm,
    m: &'a mut Model,
    labels: Vec<usize>,
    miss: usize,
    log: bool,
}
fn local(i: u16) -> i32 {
    8 * (1 + i32::from(i))
}

// r15 = arena, r14d = bump cursor, r13d = work budget, r12d = depth.
// rdi points at the receiver/closure followed by locals, a capture
// pointer and the operand stack. Overlap arguments with callee locals.
pub(super) fn generate(m: &mut Model, log: bool) -> Option<Vec<u8>> {
    let mut a = Asm::new();
    let labels: Vec<_> = (0..m.funcs.len()).map(|_| a.label()).collect();
    a.bytes(&[
        0x41, 0x54, 0x41, 0x55, 0x41, 0x56, 0x41, 0x57, 0x49, 0x89, 0xff, 0x41, 0x89, 0xf6,
    ]);
    a.bytes(&[0x48, 0x81, 0xc7]);
    a.bytes(&HEAP.to_le_bytes());
    a.bytes(&[0x41, 0xbd]);
    a.bytes(&8_000_000i32.to_le_bytes());
    a.bytes(&[0x41, 0xbc]);
    a.bytes(&(DEPTH as i32).to_le_bytes());
    a.bytes(&[0xe8]);
    a.rel32(labels[0]);
    a.bytes(&[0x41, 0x5f, 0x41, 0x5e, 0x41, 0x5d, 0x41, 0x5c, 0xc3]);
    let mut e = Emitter {
        a,
        m,
        labels,
        miss: 0,
        log,
    };
    for j in 0..e.m.funcs.len() {
        e.a.bind(e.labels[j]);
        if let Body::Js(c) = e.m.funcs[j].body.clone() {
            e.function(j, &c)?
        }
    }
    #[cfg(lumen_x64)]
    return Some(e.a.finish(&mut [], &mut []));
    #[cfg(lumen_arm64)]
    e.a.finish()
}
impl Emitter<'_> {
    fn imm(&mut self, x: i32) {
        self.a.bytes(&x.to_le_bytes())
    }
    fn mov(&mut self, x: i64) {
        if i32::try_from(x).is_ok() {
            self.a.bytes(&[0x48, 0xc7, 0xc0]);
            self.imm(x as i32)
        } else {
            self.a.bytes(&[0x48, 0xb8]);
            self.a.bytes(&x.to_le_bytes())
        }
    }
    fn load(&mut self, x: i32) {
        self.a.mem(&[0x48, 0x8b], 0x87, x)
    }
    fn load_c(&mut self, x: i32) {
        self.a.mem(&[0x48, 0x8b], 0x8f, x)
    }
    fn store(&mut self, x: i32) {
        self.a.mem(&[0x48, 0x89], 0x87, x)
    }
    fn literal(&mut self, x: i32, k: i64) {
        self.mov(k);
        self.store(x)
    }
    fn fail(&mut self, cc: u8) {
        self.a.jcc(cc, self.miss)
    }
    fn tag(&mut self, x: i32, t: i64) {
        self.a.mem(&[0x81], 0xbf, x + 4);
        self.imm((t >> 32) as i32)
    }
    fn addr(&mut self, x: i32) {
        self.a.mem(&[0x8b], 0x87, x)
    }
    fn heap(&mut self, store: bool, off: i32) {
        // [r15+rax+off] -> rax, or rcx -> [r15+rax+off].
        self.a.bytes(&[
            0x49,
            if store { 0x89 } else { 0x8b },
            if store { 0x8c } else { 0x84 },
            0x07,
        ]);
        self.imm(off);
    }
    fn bump(&mut self, n: i32) {
        self.a.bytes(&[0x41, 0x81, 0xfe]);
        self.imm(HEAP - n);
        self.fail(0x87);
        self.a.bytes(&[0x44, 0x89, 0xf0, 0x41, 0x81, 0xc6]);
        self.imm(n)
    }
    fn tagged(&mut self, t: i64) {
        self.a.bytes(&[0x48, 0xb9]);
        self.a.bytes(&t.to_le_bytes());
        self.a.bytes(&[0x48, 0x09, 0xc8])
    }
    fn constant(&mut self, v: &Value) -> Option<i64> {
        if let Value::Str(s) = v {
            if self.m.data.len() >= HEAP as usize / 32 || !s.is_ascii() || s.len() > 65536 {
                return None;
            }
            let at = self.m.data.len() * 8;
            self.m.data.push(s.len() as u64);
            for part in s.as_bytes().chunks(8) {
                let mut b = [0; 8];
                b[..part.len()].copy_from_slice(part);
                self.m.data.push(u64::from_le_bytes(b))
            }
            return Some(STRING + at as i64);
        }
        immediate(v)
    }
    fn function(&mut self, j: usize, c: &Chunk) -> Option<()> {
        let cfg = Cfg::build(c).ok()?;
        let (params, slots) = c.jit_frame();
        if cfg.jit_stack_capacity() > 128 || slots > 96 || params > slots {
            return None;
        }
        let ops = c.jit_ops();
        let pcs: Vec<_> = ops.iter().map(|_| self.a.label()).collect();
        self.miss = self.a.label();
        self.a.bytes(&[0x41, 0xff, 0xcc]);
        self.fail(0x84);
        self.tick();
        let cap = local(slots as u16);
        let n = self.m.funcs[j].caps.len();
        if n > 0 {
            self.bump(8 * n as i32);
            self.store(cap);
            for k in 0..n {
                if let Some(arg) = self.m.funcs[j].caps[k].1 {
                    if arg as usize >= params {
                        return None;
                    }
                    self.load_c(local(arg));
                } else {
                    self.a.bytes(&[0x48, 0xb9]);
                    self.a.bytes(&UNDEF.to_le_bytes())
                }
                self.heap(true, 8 * k as i32)
            }
        } else {
            self.literal(cap, 0)
        }
        for k in params..slots {
            self.literal(local(k as u16), UNDEF)
        }
        for (pc, &op) in ops.iter().enumerate() {
            if self.a.code.len() > 1024 * 1024 || self.m.data.len() >= HEAP as usize / 32 {
                return None;
            }
            self.a.bind(pcs[pc]);
            let Some(depth) = cfg.stack_depth_at(pc) else {
                self.a.jmp(self.miss);
                continue;
            };
            let sp = cap + 8 + depth as i32 * 8;
            if depth == 0 && matches!(op, Op::LoadLocal(_)) {
                self.reduce(j, c, pc, sp, &pcs);
            }
            use Op::*;
            if matches!(op, Gt | Ge | Lt | Le | EqEq | NotEq) {
                if let Some(&JumpIfFalse(t)) = ops.get(pc + 1) {
                    if t as usize > pc + 1 {
                        self.compare_branch(op, sp, *pcs.get(t as usize)?, *pcs.get(pc + 2)?);
                        continue;
                    }
                }
            }
            match op {
                LoadThis if c.uses_this() => {
                    self.load(0);
                    self.store(sp)
                }
                LoadLocal(s) => {
                    self.load(local(s));
                    self.store(sp)
                }
                StoreLocal(s) => {
                    self.load(sp - 8);
                    self.store(local(s))
                }
                Const(k) => {
                    if let Some(x) = self.constant(c.graph_const(k)) {
                        self.literal(sp, x)
                    } else {
                        self.a.jmp(self.miss)
                    }
                }
                Undef => self.literal(sp, UNDEF),
                Pop => {}
                Dup => {
                    self.load(sp - 8);
                    self.store(sp)
                }
                Dup2 => {
                    self.load(sp - 16);
                    self.store(sp);
                    self.load(sp - 8);
                    self.store(sp + 8)
                }
                MakeClosure(k, _) => {
                    let id = self.m.funcs[j].nested[&k];
                    self.addr(cap);
                    self.tagged(function(id));
                    self.store(sp)
                }
                StoreNameCached(n, _)
                | LoadName(n, _)
                | LoadNameForCall(n, _)
                | LoadCap(n)
                | StoreCap(n) => {
                    let key = c.jit_name(n);
                    let write = matches!(op, StoreNameCached(..) | StoreCap(..));
                    let method = matches!(op, LoadNameForCall(..));
                    let dest = sp + 8 * i32::from(method);
                    if method {
                        self.literal(sp, UNDEF)
                    }
                    let f = &self.m.funcs[j];
                    let location = f
                        .cap(key)
                        .map(|k| (cap, k))
                        .or_else(|| self.m.funcs[f.parent?].cap(key).map(|k| (0, k)));
                    if let Some((ptr, k)) = location {
                        self.addr(ptr);
                        if write {
                            self.load_c(sp - 8)
                        }
                        self.heap(write, 8 * k as i32);
                        if !write {
                            self.store(dest)
                        }
                    } else if let Some(&v) = f.bindings.get(key).filter(|&&v| !write && v != MISS) {
                        self.literal(dest, v)
                    } else {
                        self.a.jmp(self.miss)
                    }
                }
                GetProp(n, _) | GetPropLocal(_, n, _) | GetPropThis(n, _) | GetMethod(n, _) => {
                    let src = match op {
                        GetPropLocal(s, ..) => local(s),
                        GetPropThis(..) => 0,
                        _ => sp - 8,
                    };
                    self.get(src, c.jit_name(n), matches!(op, GetMethod(..)));
                    self.store(if matches!(op, GetProp(..)) {
                        sp - 8
                    } else {
                        sp
                    })
                }
                AppendProp(n, _)
                | SetProp(n, _)
                | SetPropDrop(n, _)
                | SetPropLocalDrop(_, n, _)
                | SetPropThisDrop(n, _) => {
                    if matches!(op, AppendProp(..)) {
                        self.binary(Add, sp)
                    }
                    let sp = sp - 8 * i32::from(matches!(op, AppendProp(..)));
                    let src = match op {
                        SetPropLocalDrop(s, ..) => local(s),
                        SetPropThisDrop(..) => 0,
                        _ => sp - 16,
                    };
                    self.tag(src, OBJECT);
                    self.fail(0x85);
                    self.addr(src);
                    self.load_c(sp - 8);
                    self.heap(true, self.m.field(c.jit_name(n))?);
                    if matches!(op, SetProp(..)) {
                        self.load(sp - 8);
                        self.store(sp - 16)
                    }
                }
                MakeObject(first, count, t) if t != u32::MAX => {
                    let base = sp - 8 * i32::from(count);
                    let mut init = vec![];
                    for k in 0..u32::from(count) {
                        init.push((self.m.field(c.jit_name(first + k))?, base + 8 * k as i32))
                    }
                    self.record(0, &init);
                    self.store(base)
                }
                MakeArray(n) => {
                    let base = sp - 8 * i32::from(n);
                    self.array(base, n as usize, None)?
                }
                MakeConstArray(k) => {
                    let arr = c.graph_array(k)?;
                    self.array(sp, arr.len(), Some(&arr))?
                }
                ToPropKey | ToPropKeyLocal(_) => {
                    self.load(sp - 8);
                    self.a.bytes(&[0x48, 0x3d]);
                    self.imm(HEAP);
                    self.fail(0x83)
                }
                GetElem | GetElemLocal(_) => {
                    let (src, out) = match op {
                        GetElemLocal(s) => (local(s), sp - 8),
                        _ => (sp - 16, sp - 16),
                    };
                    self.element(src, sp - 8);
                    self.store(out)
                }
                SetElemDrop | SetElemLocalDrop(_) => {
                    let src = match op {
                        SetElemLocalDrop(s) => local(s),
                        _ => sp - 24,
                    };
                    self.put(src, Some(sp - 16), sp - 8)
                }
                Add | Sub | Mul | BitAnd | BitOr | BitXor | Shl | Shr | UShr | EqEq | NotEq
                | StrictEq | StrictNotEq | Gt | Ge | Le | Lt => self.binary(op, sp),
                Not => {
                    self.truth(sp - 8);
                    self.boolean(0x94);
                    self.store(sp - 8)
                }
                Neg => self.negate(sp - 8),
                UpdateNameCached(n, _, kind) => {
                    let key = c.jit_name(n);
                    let f = &self.m.funcs[j];
                    if let Some((ptr, k)) = f
                        .parent
                        .and_then(|p| self.m.funcs[p].cap(key).map(|k| (0, k)))
                    {
                        self.addr(ptr);
                        self.heap(false, 8 * k as i32);
                        self.store(cap);
                        self.update(cap, kind, sp);
                        self.addr(ptr);
                        self.load_c(cap);
                        self.heap(true, 8 * k as i32);
                    } else {
                        self.a.jmp(self.miss)
                    }
                }
                UpdateLocal(s, kind) => self.update(local(s), kind, sp),
                Jump(t) | JumpIfFalse(t) | JumpIfFalsePeek(t) | JumpIfTruePeek(t) => {
                    if t as usize <= pc {
                        self.tick()
                    }
                    let target = *pcs.get(t as usize)?;
                    if matches!(op, Jump(_)) {
                        self.a.jmp(target)
                    } else {
                        self.truth(sp - 8);
                        self.a.jcc(
                            if matches!(op, JumpIfTruePeek(_)) {
                                0x85
                            } else {
                                0x84
                            },
                            target,
                        )
                    }
                }
                Call(n, _) | CallWithThis(n, _) | New(n, _) => {
                    let src = (0..pc).rev().find(|&at| {
                        cfg.stack_depth_at(at + 1) == Some(depth - n as usize)
                            && (matches!(ops[at], Op::GetProp(..))
                                || cfg
                                    .stack_depth_at(at)
                                    .is_some_and(|k| k < depth - n as usize))
                    });
                    self.call(
                        j,
                        c,
                        src.map(|k| ops[k]),
                        sp,
                        n as usize,
                        matches!(op, CallWithThis(..)),
                        matches!(op, New(..)),
                    )?
                }
                Return | ReturnUndef => {
                    if matches!(op, Return) {
                        self.load(sp - 8)
                    } else {
                        self.mov(UNDEF)
                    }
                    self.a.bytes(&[0x41, 0xff, 0xc4, 0xf8, 0xc3]);
                }
                _ => self.a.jmp(self.miss),
            }
        }
        self.a.bind(self.miss);
        self.mov(MISS);
        self.a.bytes(&[0xf9, 0xc3]);
        Some(())
    }
    fn tick(&mut self) {
        self.a.bytes(&[0x41, 0xff, 0xcd]);
        self.fail(0x84)
    }
}
