//! Scalar paths over one borrowed object. Prove every access and
//! numeric input before the first effect. Once committed, the program has
//! no calls, exits, allocations or changes to object ownership.
use super::{Asm, JitLayout, Op, Source};
use crate::value::{PACK_BOOL, PROP_ACCESSOR, PROP_WRITABLE};

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Object,
    Number,
    Boolean,
}

struct Field {
    cache: usize,
    offset: i32,
    input: bool,
    written: Option<Kind>,
}

enum Step {
    Argument(u8, i32),
    Read(u8, i32),
    Write(u8, i32, Kind),
    Move(u8, u8),
    Const(u8, u64),
    Binary(u8, Op),
    RequireFalse(u8),
    Save(u8, u8),
    Reload(u8, u8),
}

pub(super) struct Plan {
    pub(super) returns_this: bool,
    shapes: [u32; 2],
    fields: Vec<Field>,
    steps: Vec<Step>,
    preview: Vec<Step>,
}

impl Plan {
    pub(super) fn build(source: &Source<'_>, argc: usize, layout: &JitLayout) -> Option<Self> {
        let (body, returns_this) = match source.jit_ops() {
            [body @ .., Op::LoadThis, Op::Return, Op::ReturnUndef] => (body, true),
            [body @ .., Op::ReturnUndef] if argc <= 1 => (body, false),
            _ => return None,
        };
        Self::parse(source, argc, layout, 0, body, None, true, returns_this)
    }

    fn parse(
        source: &Source<'_>,
        argc: usize,
        layout: &JitLayout,
        start: usize,
        body: &[Op],
        scratch: Option<u16>,
        leaf: bool,
        returns_this: bool,
    ) -> Option<Self> {
        let on_this = argc == 0 || returns_this;
        if !(4..=192).contains(&body.len()) || layout.entry_writable != layout.entry_accessor {
            return None;
        }
        let mut fields: Vec<Field> = Vec::new();
        let mut steps = Vec::new();
        let mut stack = Vec::new();

        let mut shapes = None;
        let mut stores = 0;
        let mut local = None;
        let mut next = 0;
        let mut conditional = false;
        let mut budget = 48;
        while next < body.len() {
            let pc = next;
            let op = body[pc];
            next += 1;
            budget -= 1;
            if budget < 0 {
                return None;
            }
            let mut field = || {
                let site = source.site(start + pc);
                let (pair, slot) = site.common_slot()?;
                if *shapes.get_or_insert(pair) != pair || site.cache == 0 {
                    return None;
                }

                let base = (slot as usize).checked_mul(layout.entry_size)?;
                i32::try_from(base.checked_add(layout.entry_accessor.max(layout.entry_value))?)
                    .ok()?;
                let offset = base as i32;
                let idx = fields
                    .iter()
                    .position(|f| f.offset == offset)
                    .unwrap_or_else(|| {
                        fields.push(Field {
                            cache: site.cache,
                            offset,
                            input: false,
                            written: None,
                        });
                        fields.len() - 1
                    });
                Some(idx)
            };
            let depth = stack.len() as u8;
            match op {
                Op::LoadThis if on_this => stack.push(Kind::Object),
                Op::LoadLocal(s) if returns_this && (s as usize) < argc => {
                    // Arguments stay in the caller's stack through the last write.
                    steps.push(Step::Argument(depth, 16 * (i32::from(s) - argc as i32) + 8));
                    stack.push(Kind::Number);
                }
                Op::LoadLocal(0) if !on_this => stack.push(Kind::Object),
                Op::Dup if stack.last() == Some(&Kind::Object) => stack.push(Kind::Object),
                Op::LoadLocal(s) if s == scratch.unwrap_or(argc as u16) => {
                    stack.push(if scratch.is_some() {
                        Kind::Number
                    } else {
                        local?
                    });
                    steps.push(Step::Move(depth, 4));
                }
                Op::StoreLocal(s) if s == scratch.unwrap_or(argc as u16) => {
                    let k = stack.pop()?;
                    if k == Kind::Object || (scratch.is_some() && k != Kind::Number) {
                        return None;
                    }
                    local = Some(k);
                    steps.push(Step::Move(4, depth - 1));
                }
                Op::Const(k) => {
                    let (tag, bits) = source.constant(k)?;
                    let (kind, bits) = match tag {
                        4 => (Kind::Number, bits),
                        3 | 259 => (Kind::Boolean, PACK_BOOL | (tag >> 8)),
                        _ => return None,
                    };
                    steps.push(Step::Const(depth, bits));
                    stack.push(kind);
                }
                Op::GetProp(..) | Op::GetPropThis(..) | Op::GetPropLocal(0, ..) => {
                    match op {
                        Op::GetProp(..) if stack.pop()? == Kind::Object => {}
                        Op::GetPropThis(..) if on_this => {}
                        Op::GetPropLocal(..) if !on_this => {}
                        _ => return None,
                    }
                    let idx = field()?;
                    let f = &mut fields[idx];
                    if f.written.is_none() {
                        f.input = true;
                    }
                    steps.push(Step::Read(stack.len() as u8, f.offset));
                    stack.push(f.written.unwrap_or(Kind::Number));
                }
                Op::JumpIfFalse(t) if leaf => {
                    if stack.pop()? != Kind::Boolean
                        || (t as usize) <= pc
                        || t as usize > body.len()
                    {
                        return None;
                    }
                    conditional = true;
                    steps.push(Step::RequireFalse(depth - 1));
                    next = t as usize;
                }
                Op::UpdateProp(_, _, kind) => {
                    use crate::bytecode::UpdKind::*;
                    if depth >= 4
                        || stack.pop()? != Kind::Object
                        || !matches!(kind, PreInc | PreDec)
                    {
                        return None;
                    }
                    let idx = field()?;
                    let f = &mut fields[idx];
                    match f.written {
                        None => f.input = true,
                        Some(Kind::Number) => {}
                        _ => return None,
                    }
                    let dst = depth - 1;
                    steps.push(Step::Read(dst, f.offset));
                    steps.push(Step::Const(depth, 1f64.to_bits()));
                    steps.push(Step::Binary(
                        dst,
                        if matches!(kind, PreInc) {
                            Op::Add
                        } else {
                            Op::Sub
                        },
                    ));
                    steps.push(Step::Write(dst, f.offset, Kind::Number));
                    f.written = Some(Kind::Number);
                    stack.push(Kind::Number);
                    stores += 1;
                }
                Op::AppendProp(..) => {
                    if stack.pop()? != Kind::Number
                        || stack.pop()? != Kind::Number
                        || stack.pop()? != Kind::Object
                    {
                        return None;
                    }
                    let idx = field()?;
                    let f = &mut fields[idx];
                    f.written = Some(Kind::Number);
                    steps.push(Step::Binary(depth - 2, Op::Add));
                    steps.push(Step::Write(depth - 2, f.offset, Kind::Number));
                    stores += 1;
                }
                Op::SetProp(..)
                | Op::SetPropDrop(..)
                | Op::SetPropThisDrop(..)
                | Op::SetPropLocalDrop(0, ..) => {
                    let k = stack.pop()?;
                    if k == Kind::Object {
                        return None;
                    }
                    match op {
                        Op::SetProp(..) | Op::SetPropDrop(..) if stack.pop()? == Kind::Object => {}
                        Op::SetPropThisDrop(..) if on_this => {}
                        Op::SetPropLocalDrop(..) if !on_this => {}
                        _ => return None,
                    }
                    let idx = field()?;
                    let f = &mut fields[idx];
                    f.written = Some(k);
                    steps.push(Step::Write(depth - 1, f.offset, k));
                    if matches!(op, Op::SetProp(..)) {
                        steps.push(Step::Move(depth - 2, depth - 1));
                        stack.push(k);
                    }
                    stores += 1;
                }
                Op::Add
                | Op::Sub
                | Op::Mul
                | Op::Div
                | Op::BitAnd
                | Op::BitOr
                | Op::BitXor
                | Op::Shl
                | Op::Shr
                | Op::UShr
                | Op::EqEq
                | Op::StrictEq
                | Op::NotEq
                | Op::StrictNotEq
                | Op::Lt
                | Op::Le
                | Op::Gt
                | Op::Ge => {
                    if stack.pop()? != Kind::Number || stack.pop()? != Kind::Number {
                        return None;
                    }
                    steps.push(Step::Binary(depth - 2, op));
                    stack.push(if super::condition(&op).is_some() {
                        Kind::Boolean
                    } else {
                        Kind::Number
                    });
                }
                _ => return None,
            }
            if stack.len() > 4 {
                return None;
            }
        }
        if !stack.is_empty() || stores < 2 {
            return None;
        }
        // On SysV x64 xmm8..15 are volatile. Hold each pending value
        // there until the last possible exit, forwarding the latest
        // write on subsequent reads of the same checked slot.
        let mut preview = Vec::new();
        if conditional {
            if stores > 8 {
                return None;
            }
            let mut offsets = Vec::new();
            for step in std::mem::take(&mut steps) {
                match step {
                    Step::Write(src, off, kind) => {
                        let index = offsets.len() as u8;
                        preview.push(Step::Save(index, src));
                        offsets.push(off);
                        steps.push(Step::Reload(0, index));
                        steps.push(Step::Write(0, off, kind));
                    }
                    Step::Read(dst, off) => {
                        if let Some(index) = offsets.iter().rposition(|&o| o == off) {
                            preview.push(Step::Reload(dst, index as u8));
                        } else {
                            preview.push(step);
                        }
                    }
                    _ => preview.push(step),
                }
            }
        }
        Some(Self {
            returns_this,
            preview,
            shapes: shapes?,
            fields,
            steps,
        })
    }

    // A callee may be compiled before a second receiver shape appears.
    // Validate every offset against the live ICs once per new layout.
    // A published shape proves only the mapping of keys to slots. All
    // length, tag and attribute checks still run on every invocation.
    fn guard_shape(&self, a: &mut Asm, layout: &JitLayout, miss: usize, adaptive: bool) {
        use crate::bytecode::{
            CallIc, IcState, IC_OFF_DEPTH, IC_OFF_RECV_SHAPE, IC_OFF_SLOT, PROP_IC_WAYS,
        };
        use std::mem::{offset_of, size_of};
        let body = layout.obj_from_rc;
        a.ordinary(
            2,
            (body + layout.obj_ic_plain) as i32,
            (body + layout.obj_exotic) as i32,
            layout.exotic_none_tag,
            miss,
        );
        let hit = a.label();
        a.mem(
            &[0x45, 0x8b],
            0x9a,
            (body + layout.obj_props + layout.props_shape) as i32,
        ); // r11d=shape
        for shape in [
            Some(self.shapes[0]),
            (self.shapes[1] != self.shapes[0]).then_some(self.shapes[1]),
        ]
        .into_iter()
        .flatten()
        {
            a.bytes(&[0x41, 0x81, 0xfb]);
            a.bytes(&shape.to_le_bytes());
            a.jcc(0x84, hit);
        }
        if !adaptive {
            a.jmp(miss);
            a.bind(hit);
            return;
        }
        a.bytes(&[0x45, 0x85, 0xdb]);
        a.jcc(0x84, miss); // zero is the empty alternate
        a.mem(&[0x49, 0x8b], 0x80, offset_of!(CallIc, code) as i32);
        let alternate = offset_of!(super::JitCode, scalar_shape) as i32;
        a.mem(&[0x44, 0x39], 0x98, alternate);
        a.jcc(0x84, hit);
        for field in &self.fields {
            a.bytes(&[0x49, 0xb9]);
            a.bytes(&field.cache.to_le_bytes());
            let found = a.label();
            const STRIDE: usize = size_of::<IcState>();
            const _: () = assert!(STRIDE <= i8::MAX as usize);
            for way in 0..PROP_IC_WAYS {
                a.mem(&[0x45, 0x39], 0x99, IC_OFF_RECV_SHAPE as i32);
                if way + 1 == PROP_IC_WAYS {
                    a.jcc(0x85, miss);
                } else {
                    a.jcc(0x84, found);
                    a.bytes(&[0x49, 0x83, 0xc1, STRIDE as u8]);
                }
            }
            a.bind(found);
            a.mem(&[0x41, 0x80], 0xb9, IC_OFF_DEPTH as i32);
            a.bytes(&[0]);
            a.jcc(0x85, miss);
            a.mem(&[0x41, 0x81], 0xb9, IC_OFF_SLOT as i32);
            a.bytes(&((field.offset as usize / layout.entry_size) as u32).to_le_bytes());
            a.jcc(0x85, miss);
        }
        a.mem(&[0x44, 0x89], 0x98, alternate);
        a.bind(hit);
    }

    pub(super) fn guard(&self, a: &mut Asm, layout: &JitLayout, owner: i32, miss: usize) {
        let restore = a.label();
        let ready = a.label();
        a.bytes(&[0x41, 0x52]); // save helper argument
        a.mem(&[0x4d, 0x8b], 0x95, owner + 8);
        self.guard_shape(a, layout, restore, true);
        self.fields(a, layout, restore);
        if !self.preview.is_empty() {
            let failed = a.label();
            // Bitwise operations may use both rcx and r10. Preserve
            // the call kind and the helper argument across every exit.
            a.bytes(&[0x51]);
            Self::emit_steps(&self.preview, a, layout, Some(failed));
            a.bytes(&[0x59, 0x41, 0x5a]);
            a.jmp(ready);
            a.bind(failed);
            a.bytes(&[0x59]);
            a.jmp(restore);
        }
        a.bytes(&[0x41, 0x5a]);
        a.jmp(ready);
        a.bind(restore);
        a.bytes(&[0x41, 0x5a]);
        a.jmp(miss);
        a.bind(ready);
    }

    fn fields(&self, a: &mut Asm, layout: &JitLayout, restore: usize) {
        let length = layout.obj_from_rc + layout.obj_props + layout.props_entries;
        a.mem(&[0x49, 0x81], 0xba, length as i32);
        let max = self
            .fields
            .iter()
            .map(|f| f.offset as usize / layout.entry_size)
            .max()
            .unwrap();
        a.bytes(&(max as u32).to_le_bytes());
        a.jcc(0x86, restore);
        a.entries(layout, (length + 8) as i32, 2, 0);
        for f in &self.fields {
            let flags = f.offset + layout.entry_accessor as i32;
            a.mem(&[0xf6], 0x80, flags);
            a.bytes(&[PROP_ACCESSOR as u8]);
            a.jcc(0x85, restore);
            if f.written.is_some() {
                a.mem(&[0xf6], 0x80, flags);
                a.bytes(&[PROP_WRITABLE as u8]);
                a.jcc(0x84, restore);
            }
            let value = f.offset + layout.entry_value as i32;
            a.mem(&[0xf2, 0x0f, 0x10], 0x80, value);
            a.bytes(&[0x66, 0x0f, 0x2e, 0xc0]);
            if f.input {
                a.jcc(0x8a, restore);
            } else {
                // Also allow an overwritten Boolean. All other tagged
                // values, including owning pointers, use normal cleanup.
                let scalar = a.label();
                a.jcc(0x8b, scalar);
                a.mem(&[0x66, 0x81], 0xb8, value + 6);
                a.bytes(&((PACK_BOOL >> 48) as u16).to_le_bytes());
                a.jcc(0x85, restore);
                a.bind(scalar);
            }
        }
        a.bytes(&[0x66, 0x48, 0x0f, 0x6e, 0xe8]); // xmm5 = entries through ownership checks
    }

    pub(super) fn commit(&self, a: &mut Asm, layout: &JitLayout) {
        Self::emit_steps(&self.steps, a, layout, None);
    }

    fn emit_steps(steps: &[Step], a: &mut Asm, layout: &JitLayout, miss: Option<usize>) {
        a.bytes(&[0x66, 0x49, 0x0f, 0x7e, 0xeb]); // r11 = entries
        for step in steps {
            match *step {
                Step::Argument(dst, off) => a.mem(&[0xf2, 0x41, 0x0f, 0x10], 0x85 | dst << 3, off),
                Step::Read(dst, off) => a.mem(
                    &[0xf2, 0x41, 0x0f, 0x10],
                    0x83 | dst << 3,
                    off + layout.entry_value as i32,
                ),
                Step::Write(src, off, k) => {
                    if k == Kind::Number {
                        super::super::array_loop::canonicalize(a, src);
                    } else {
                        a.bytes(&[0x66, 0x48, 0x0f, 0x7e, 0xc2 | src << 3]);
                    }
                    a.mem(&[0x49, 0x89], 0x93, off + layout.entry_value as i32);
                }
                Step::Move(dst, src) => a.bytes(&[0x66, 0x0f, 0x28, 0xc0 | dst << 3 | src]),
                Step::Const(dst, bits) => super::super::numeric_loop::constant(a, dst, bits),
                Step::Binary(dst, op) => binary(a, dst, op),
                Step::Save(index, src) => {
                    a.bytes(&[0x66, 0x44, 0x0f, 0x28, 0xc0 | index << 3 | src])
                }
                Step::Reload(dst, index) => {
                    a.bytes(&[0x66, 0x41, 0x0f, 0x28, 0xc0 | dst << 3 | index])
                }
                Step::RequireFalse(src) => {
                    a.bytes(&[0x66, 0x0f, 0x7e, 0xc0 | src << 3, 0xa8, 1]);
                    a.jcc(0x85, miss.unwrap());
                }
            }
        }
    }
}

fn binary(a: &mut Asm, dst: u8, op: Op) {
    let pair = 0xc0 | dst << 3 | (dst + 1);
    if let Some(cc) = super::condition(&op) {
        let unequal = matches!(op, Op::NotEq | Op::StrictNotEq);
        a.bytes(&[0x66, 0x0f, 0x2e, pair, 0x0f, cc + 16, 0xc0]);
        // Unordered comparisons are true only for inequality.
        if unequal {
            a.bytes(&[0x0f, 0x9a, 0xc2, 0x08, 0xd0]);
        } else {
            a.bytes(&[0x0f, 0x9b, 0xc2, 0x20, 0xd0]);
        }
        a.bytes(&[0x0f, 0xb6, 0xc0, 0x48, 0xba]);
        a.bytes(&PACK_BOOL.to_le_bytes());
        a.bytes(&[0x48, 0x09, 0xd0, 0x66, 0x48, 0x0f, 0x6e, 0xc0 | dst << 3]);
    } else if matches!(op, Op::Add | Op::Sub | Op::Mul | Op::Div) {
        let opcode = match op {
            Op::Add => 0x58,
            Op::Sub => 0x5c,
            Op::Mul => 0x59,
            _ => 0x5e,
        };
        a.bytes(&[0xf2, 0x0f, opcode, pair]);
    } else {
        super::super::array_loop::truncate(a, dst, false);
        super::super::array_loop::truncate(a, dst + 1, true);
        a.bitop_result(&op, dst);
    }
}

// Share one receiver proof across a straight-line group inside a larger
// function. Keep ordinary entries for every interior branch target.
// A local may be carried in xmm4 only when it starts as a number or
// is overwritten before its first read, and its old value needs no drop.
pub(in crate::jit::x64) fn block(
    a: &mut Asm,
    source: &Source<'_>,
    layout: &JitLayout,
    pcs: &[usize],
    pc: usize,
) -> usize {
    if super::prop_probe_offsets(layout).is_none() {
        return pc;
    }
    let ops = source.jit_ops();
    let mut ends = Vec::new();
    let mut scratch = None;
    let mut input = false;
    let mut output = false;
    for (i, op) in ops[pc..ops.len() - 1].iter().take(48).enumerate() {
        match *op {
            Op::LoadLocal(s) | Op::StoreLocal(s) => {
                if *scratch.get_or_insert(s) != s {
                    break;
                }
                if matches!(op, Op::StoreLocal(_)) {
                    output = true
                } else if !output {
                    input = true
                }
            }
            Op::SetPropThisDrop(..) | Op::AppendProp(..) | Op::SetPropDrop(..) => {
                ends.push((pc + i + 1, scratch, input, output));
            }
            Op::Const(_)
            | Op::LoadThis
            | Op::Dup
            | Op::GetProp(..)
            | Op::GetPropThis(..)
            | Op::SetProp(..)
            | Op::Add
            | Op::Sub
            | Op::Mul
            | Op::Div
            | Op::Shl
            | Op::Shr
            | Op::UShr
            | Op::BitAnd
            | Op::BitOr
            | Op::BitXor
            | Op::EqEq
            | Op::StrictEq
            | Op::NotEq
            | Op::StrictNotEq
            | Op::Lt
            | Op::Le
            | Op::Gt
            | Op::Ge => {}
            _ => break,
        }
    }
    // A short attempt limit also bounds planner work for incompatible
    // shapes near the end of a long group.
    for &(end, scratch, input, output) in ends.iter().skip(1).rev().take(3) {
        let Some(plan) = Plan::parse(source, 0, layout, pc, &ops[pc..end], scratch, false, false)
        else {
            continue;
        };
        let miss = a.label();
        if let Some(s) = scratch {
            let off = i32::from(s) * 16;
            a.load_byte_r15(off);
            if input {
                a.bytes(&[0x83, 0xf8, 4]);
                a.jcc(0x85, miss);
                a.mem(&[0xf2, 0x41, 0x0f, 0x10], 0xa7, off + 8);
            } else {
                a.bytes(&[0x83, 0xf8, 4]);
                a.jcc(0x87, miss);
            }
        }
        super::super::emit_prop_receiver(a, super::super::PropRecv::This, miss);
        plan.guard_shape(a, layout, miss, false);
        plan.fields(a, layout, miss);
        plan.commit(a, layout);
        if let Some(s) = scratch.filter(|_| output) {
            let off = i32::from(s) * 16;
            a.mem(&[0x41, 0xc6], 0x87, off);
            a.bytes(&[4]);
            a.mem(&[0xf2, 0x41, 0x0f, 0x11], 0xa7, off + 8);
        }
        a.jmp(pcs[end]);
        a.bind(miss);
        return end;
    }
    pc
}

#[test]
fn fluent_numeric_methods_keep_the_receiver_and_guard_all_writes() {
    use crate::{bytecode::Tier, Completion, Engine};
    let script = r#"
        class Point {
            constructor(){ this.x = this.y = this.z = 0; }
            set(x,y,z){ this.x=x; this.y=y; this.z=z; return this; }
            scale(k){ this.x *= k; this.y *= k; return this; }
        }
        function update(p,x,y,z){ return p.set(x,y,z).scale(2); }
        function fresh(n){ return new Point().set(n,n+1,n+2); }
        const p = new Point();
        for (let i=0; i<400; i++) {
            if (update(p,i,1,-0)!==p || p.x!==2*i || p.y!==2 || !Object.is(p.z,-0))
                throw "identity";
            if (fresh(i).z!==i+2) throw "temporary";
        }
        const held = {};
        if (p.set(NaN,Infinity,held)!==p || !Number.isNaN(p.x) || p.z!==held) throw "tags";
        p.set(1,2,3);
        let seen = 0;
        Object.defineProperty(p, "y", { set(v){ seen++; if (this.x===4) throw v; } });
        try { update(p,4,7,9); } catch(e) { if (e!==7) throw e; }
        if (seen!==1 || p.x!==4 || p.z!==3) throw "setter";
        const q = new Point();
        Object.defineProperty(q,"z",{writable:false});
        try { update(q,2,3,4); } catch(e) { if (e.name!=="TypeError") throw e; }
        [q.x,q.y,q.z].join()
    "#;
    for tier in [Tier::Interp, Tier::Jit] {
        let mut e = Engine::new();
        e.set_tier(tier);
        e.set_tier_threshold(8);
        match e.eval(script, false).unwrap() {
            Completion::Value(v) => assert_eq!(v, "2,3,0"),
            Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
        }
    }
}
