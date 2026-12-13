//! SysV entry: r15 is the biased arena base, r14d the allocation cursor,
//! r13d the back-edge budget, r12d the remaining nesting limit. rdi points
//! at the current receiver followed by locals and operand slots. Nested
//! calls borrow the tail of the caller frame and return failure in carry.
use super::*;
use crate::jit_ir::Cfg;
use link::{id, Body, Model};
mod calls;
mod fuse;
mod ops;
pub(super) mod trace;
mod visit;

struct Emitter<'a> {
    m: &'a Model,
    probe: Option<(usize, usize)>,
    trace: Option<&'a trace::Plan>,
    a: Asm,
    labels: Vec<usize>,
    miss: usize,
    log: bool,
    layout: Option<visit::Layout>,
    record_receiver: bool,
}
pub(super) fn generate(
    m: &Model,
    c: &Chunk,
    log: bool,
    probe: Option<(usize, usize)>,
    trace: Option<&trace::Plan>,
) -> Option<Vec<u8>> {
    let mut a = Asm::new();
    let labels = (0..m.bodies.len()).map(|_| a.label()).collect();
    let root = a.label();
    let done = a.label();
    a.bytes(&[0x41, 0x54, 0x41, 0x55, 0x41, 0x56, 0x41, 0x57]);
    a.bytes(&[0x4c, 0x8d, 0xbf]);
    a.bytes(&(-REF).to_le_bytes());
    a.bytes(&[0x48, 0x81, 0xc7]);
    a.bytes(&(END - REF).to_le_bytes());
    a.bytes(&[0x41, 0xbe]);
    a.bytes(&FRESH.to_le_bytes());
    a.bytes(&[0x41, 0xbd]);
    a.bytes(&1_000_000i32.to_le_bytes());
    a.bytes(&[0x41, 0xbc]);
    a.bytes(&MAX_DEPTH.to_le_bytes());
    a.bytes(&[0xb8]);
    a.bytes(&MISS.to_le_bytes());
    a.bytes(&[0x66, 0x0f, 0x6e, 0xc0, 0x66, 0x0f, 0x70, 0xc0, 0]);
    a.bytes(&[0xe8]);
    a.rel32(root);
    a.jcc(0x83, done);
    a.bytes(&[0xb8]);
    a.bytes(&MISS.to_le_bytes());
    a.bind(done);
    a.bytes(&[0x41, 0x5f, 0x41, 0x5e, 0x41, 0x5d, 0x41, 0x5c, 0xc3]);
    let mut e = Emitter {
        a,
        m,
        labels,
        miss: 0,
        log,
        layout: None,
        record_receiver: false,
        probe,
        trace,
    };
    e.layout = e.layout(c);
    e.a.bind(root);
    e.function(c, 0)?;
    for (j, b) in m.bodies.iter().enumerate() {
        e.a.bind(e.labels[j]);
        if let Some(Body::Js(c)) = b {
            e.function(c, j)?
        } else {
            e.a.bytes(&[0xf9, 0xc3]);
        }
    }
    Some(e.a.finish(&mut [], &mut []))
}
fn local(s: u16) -> i32 {
    4 * (1 + i32::from(s))
}
impl Emitter<'_> {
    fn imm(&mut self, x: i32) {
        self.a.bytes(&x.to_le_bytes());
    }
    fn load(&mut self, off: i32) {
        self.a.mem(&[0x8b], 0x87, off)
    }
    fn load_c(&mut self, off: i32) {
        self.a.mem(&[0x8b], 0x8f, off)
    }
    fn store(&mut self, off: i32) {
        self.a.mem(&[0x89], 0x87, off)
    }
    fn literal(&mut self, off: i32, x: i32) {
        self.a.mem(&[0xc7], 0x87, off);
        self.imm(x)
    }
    fn cmp(&mut self, x: i32) {
        self.a.bytes(&[0x3d]);
        self.imm(x)
    }
    fn fail(&mut self, cc: u8) {
        self.a.jcc(cc, self.miss)
    }
    fn heap(&mut self, op: u8, sib: u8, off: i32) {
        // [r15 + index + offset], with eax as load destination or ecx as source
        let reg = if op == 0x89 { 8 } else { 0 };
        self.a.bytes(&[0x41, op]);
        if let Ok(d) = i8::try_from(off) {
            self.a.bytes(&[0x44 | reg, sib, d as u8])
        } else {
            self.a.bytes(&[0x84 | reg, sib]);
            self.imm(off)
        }
    }
    fn global(&mut self, op: u8, off: i32) {
        self.a.bytes(&[0x41, op, 0x87]);
        self.imm(REF + off)
    }
    fn function(&mut self, c: &Chunk, num: usize) -> Option<()> {
        let cfg = Cfg::build(c).ok()?;
        if cfg.jit_stack_capacity() > 64 {
            return None;
        }
        let (params, slots) = c.jit_frame();
        let ops = c.jit_ops();
        let pcs: Vec<_> = ops.iter().map(|_| self.a.label()).collect();
        self.miss = self.a.label();
        let propagate = self.a.label();
        if let Some((test, a, b)) = visit::Formula::branch(self.m, c) {
            let other = self.a.label();
            self.load(0);
            self.writable();
            self.test_field(&test, other);
            self.formula(a);
            self.a.bytes(&[0xb8]);
            self.imm(UNDEF);
            self.a.bytes(&[0xf8, 0xc3]);
            self.a.bind(other);
            self.formula(b);
            self.a.bytes(&[0xb8]);
            self.imm(UNDEF);
            self.a.bytes(&[0xf8, 0xc3]);
            self.a.bind(self.miss);
            self.a.bind(propagate);
            self.a.bytes(&[0xf9, 0xc3]);
            return Some(());
        }
        if self.visitor(c, propagate)? {
            self.a.bind(self.miss);
            self.a.bind(propagate);
            self.a.bytes(&[0xf9, 0xc3]);
            return Some(());
        }
        self.record_receiver = ops
            .iter()
            .filter(|op| match **op {
                Op::GetPropThis(n, _) | Op::SetPropThisDrop(n, _) => {
                    self.m.field(c.jit_name(n)) && c.jit_name(n) != "length"
                }
                _ => false,
            })
            .count()
            > 1;
        if self.record_receiver {
            self.load(0);
            self.writable()
        }
        for k in params..slots {
            self.literal(local(k as u16), UNDEF)
        }
        let mut block_end = vec![ops.len(); ops.len()];
        for op in ops {
            if let Op::Jump(t)
            | Op::JumpIfFalse(t)
            | Op::JumpIfFalsePeek(t)
            | Op::JumpIfTruePeek(t) = *op
            {
                if t > 0 {
                    block_end[t as usize - 1] = t as usize;
                }
            }
        }
        for k in (1..ops.len()).rev() {
            block_end[k - 1] = block_end[k - 1].min(block_end[k]);
        }
        let mut skip = 0;
        for (pc, &op) in ops.iter().enumerate() {
            self.a.bind(pcs[pc]);
            if self.probe == Some((num, pc)) {
                self.load(0);
                self.global(0x89, 4);
                self.a.bytes(&[0x44, 0x89, 0xf0]);
                self.global(0x89, 8);
                self.a.bytes(&[0xb8]);
                self.imm(TRUE);
                self.global(0x89, 12);
                self.a.jmp(self.miss);
            }
            if let Some(plan) = self.trace.filter(|p| p.method == num && p.head == pc) {
                self.trace_loop(plan)?;
            }
            if pc < skip {
                continue;
            }
            let Some(depth) = cfg.stack_depth_at(pc) else {
                self.a.jmp(self.miss);
                continue;
            };
            let sp = 4 * (slots + 1 + depth) as i32;
            if self.log {
                self.a.bytes(&[0x41, 0xb8]);
                self.imm((num * 1000 + pc) as i32);
            }
            use Op::*;
            if let Some(count) = self.fuse(c, &ops[pc..block_end[pc]], sp, propagate, pc, &pcs)? {
                skip = pc + count;
                continue;
            }
            match op {
                Const(k) => {
                    if let Some(x) = word(c.graph_const(k)) {
                        self.literal(sp, x)
                    } else {
                        self.a.jmp(self.miss)
                    }
                }
                Undef => self.literal(sp, UNDEF),
                LoadThis => {
                    self.load(0);
                    self.store(sp)
                }
                LoadLocal(s) => {
                    self.load(local(s));
                    self.store(sp)
                }
                Dup => {
                    self.load(sp - 4);
                    self.store(sp)
                }
                StoreLocal(s) => {
                    self.load(sp - 4);
                    self.store(local(s))
                }
                Pop => {}
                LoadName(n, _) | LoadNameForCall(n, _) => {
                    let name = c.jit_name(n);
                    let func = matches!(op, LoadNameForCall(..));
                    if func {
                        self.literal(sp, UNDEF)
                    }
                    if self.m.output.as_deref() == Some(name) {
                        self.global(0x8b, 0);
                        self.cmp(MISS);
                        self.fail(0x84);
                    } else {
                        let off = self.m.globals[name];
                        if off == MISS {
                            self.a.jmp(self.miss);
                            continue;
                        }
                        self.global(0x8b, off);
                    }
                    self.store(sp + 4 * i32::from(func));
                }
                StoreNameCached(..) => {
                    self.load(sp - 4);
                    self.global(0x89, 0)
                }
                GetProp(n, _) | GetPropThis(n, _) | GetPropLocal(_, n, _) | GetMethod(n, _) => {
                    self.load(match op {
                        GetPropThis(..) => 0,
                        GetPropLocal(s, ..) => local(s),
                        _ => sp - 4,
                    });
                    self.get(c.jit_name(n))?;
                    self.store(if matches!(op, GetProp(..)) {
                        sp - 4
                    } else {
                        sp
                    });
                }
                SetProp(n, _)
                | SetPropDrop(n, _)
                | SetPropThisDrop(n, _)
                | SetPropLocalDrop(_, n, _) => {
                    self.load(match op {
                        SetPropThisDrop(..) => 0,
                        SetPropLocalDrop(s, ..) => local(s),
                        _ => sp - 8,
                    });
                    self.writable();
                    self.invalidate(Some(self.m.offset(c.jit_name(n))?));
                    self.load_c(sp - 4);
                    self.heap(0x89, 7, self.m.offset(c.jit_name(n))?);
                    if matches!(op, SetProp(..)) {
                        self.a.mem(&[0x89], 0x8f, sp - 8);
                    }
                }
                UpdateLocal(s, k) => {
                    self.load(local(s));
                    self.update(k, sp);
                    self.store(local(s))
                }
                UpdateProp(n, _, k) => {
                    self.load(sp - 4);
                    self.writable();
                    self.a.bytes(&[0x89, 0xc6]);
                    let off = self.m.offset(c.jit_name(n))?;
                    self.heap(0x8b, 7, off);
                    self.update(k, sp - 4);
                    self.a.bytes(&[0x89, 0xc1]);
                    self.invalidate(Some(off));
                    self.heap(0x89, 0x37, off);
                }
                GetElem | SetElemDrop => self.element(sp, matches!(op, SetElemDrop), None),
                GetElemLocal(s) | SetElemLocalDrop(s) => {
                    self.element(sp, matches!(op, SetElemLocalDrop(_)), Some(s))
                }
                BitAnd | BitOr | BitXor | Shr | Add | Sub | Mul | Div | EqEq | NotEq | StrictEq
                | StrictNotEq | Lt | Gt | Le | Ge => self.binary(op, sp),
                Not => {
                    self.load(sp - 4);
                    self.truth();
                    self.boolean(0x94);
                    self.store(sp - 4)
                }
                Jump(t) => {
                    if (t as usize) <= pc {
                        self.a.bytes(&[0x41, 0xff, 0xcd]);
                        self.fail(0x84);
                    }
                    self.a.jmp(*pcs.get(t as usize)?)
                }
                JumpIfFalse(t) | JumpIfTruePeek(t) | JumpIfFalsePeek(t) => {
                    if (t as usize) <= pc {
                        self.a.bytes(&[0x41, 0xff, 0xcd]);
                        self.fail(0x84);
                    }
                    self.load(sp - 4);
                    self.truth();
                    self.a.jcc(
                        if matches!(op, JumpIfTruePeek(_)) {
                            0x85
                        } else {
                            0x84
                        },
                        *pcs.get(t as usize)?,
                    )
                }
                Call(n, _) | CallWithThis(n, _) | New(n, _) => {
                    let argc = n as usize;
                    let method = matches!(op, CallWithThis(..));
                    let target = sp - 4 * (1 + n as i32);
                    let producer = |d: usize| {
                        (0..pc).rev().find(|&at| {
                            cfg.stack_depth_at(at + 1) == Some(d)
                                && cfg.stack_depth_at(at).is_some_and(|k| k < d)
                        })
                    };
                    let src = producer(depth - argc).map(|p| ops[p]);
                    let parent = if method {
                        producer(depth - argc)
                            .and_then(|p| p.checked_sub(1))
                            .map(|p| ops[p])
                    } else {
                        None
                    };
                    self.dispatch(
                        c,
                        src,
                        parent,
                        target,
                        argc,
                        method,
                        matches!(op, New(..)),
                        propagate,
                    )?;
                    self.store(target - 4 * i32::from(method));
                }
                Return | ReturnUndef => {
                    if matches!(op, Return) {
                        self.load(sp - 4)
                    } else {
                        self.a.bytes(&[0xb8]);
                        self.imm(UNDEF)
                    }
                    self.a.bytes(&[0xf8, 0xc3])
                }
                _ => self.a.jmp(self.miss),
            }
        }
        self.a.bind(self.miss);
        if self.log {
            self.a.bytes(&[0x45, 0x89, 0x87]);
            self.imm(REF + 4)
        }
        self.a.bind(propagate);
        self.a.bytes(&[0xf9, 0xc3]);
        Some(())
    }
}
