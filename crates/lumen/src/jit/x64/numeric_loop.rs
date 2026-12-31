//! Enter on a backward Jump, after the ordinary templates ran the first iteration.
//! Low XMM registers hold stack temporaries, followed by local slots. Pure local
//! loops can use all sixteen volatile SysV registers, including loop constants.
//! Guards run before any changes. No JS can run until all writes are committed.
#[path = "numeric_loop/guards.rs"]
mod guards;
#[path = "numeric_loop/integer.rs"]
mod integer;
#[cfg(not(windows))]
#[path = "numeric_loop/masked.rs"]
mod masked;
#[path = "numeric_loop/views.rs"]
mod views;
#[cfg(not(windows))]
#[path = "numeric_loop/words.rs"]
mod words;
use super::{Asm, Op, Source, UpdKind};

struct Input {
    pc: usize,
    receiver: Option<u16>,
    end: usize,
    indexed: bool,
}

enum Body {
    Inline(super::ssa::LoopExpr),
    Method(super::ssa::LoopExpr, u16),
    Sqrt,
}

struct Call {
    load: usize,
    guard: usize,
    base: u8,
    body: Body,
    exit: usize,
}

struct Plan {
    views: views::Views,
    call: Option<Call>,
    slots: Vec<u16>,
    inputs: Vec<Input>,
    write: bool,
    regs: u8,
}

impl Plan {
    fn build(chunk: &Source<'_>, head: usize, jump: usize) -> Option<Self> {
        let ops = chunk.jit_ops();
        let mut slots = Vec::new();
        // Field-backed reads use the existing per-access bailout. The
        // range planner accepts only local and named view receivers.
        let memory = !ops[head..jump]
            .iter()
            .any(|op| matches!(op, Op::GetPropLocal(..) | Op::GetProp(..)))
            && ops[head..jump].iter().any(|op| {
                matches!(
                    op,
                    Op::GetElem | Op::GetElemLocal(_) | Op::SetElemDrop | Op::SetElemLocalDrop(_)
                )
            });
        let mut views = views::Views::default();
        let mut committed = false;
        let mut inputs: Vec<Input> = Vec::new();
        let mut write = false;
        let mut depth = 0u8;
        let mut peak = 0;
        let mut tested = false;
        let mut pending = None;
        // Method receivers must stay rooted and unchanged. Reserve registers
        // for either their numeric fields or the entire invariant result.
        let mut homes = 0;
        let mut objects = Vec::new();
        let mut call = None;
        let mut skip = 0;
        for pc in head..jump {
            if pc < skip {
                continue;
            }
            if memory {
                match ops[pc] {
                    Op::UpdateLocal(_, UpdKind::IncDiscard | UpdKind::DecDiscard)
                        if tested && depth == 0 =>
                    {
                        committed = true
                    }
                    _ if committed => return None,
                    Op::LoadName(..) if tested => {
                        views.name(pc, depth);
                        continue;
                    }
                    Op::GetElem | Op::GetElemLocal(_) if tested => {
                        let local = if let Op::GetElemLocal(s) = ops[pc] {
                            Some(s)
                        } else {
                            None
                        };
                        views.access(pc, local, depth.checked_sub(1)?)?;
                        continue;
                    }
                    Op::SetElemDrop | Op::SetElemLocalDrop(_) if tested && depth == 2 => {
                        let local = if let Op::SetElemLocalDrop(s) = ops[pc] {
                            Some(s)
                        } else {
                            None
                        };
                        views.access(pc, local, 0)?;
                        depth = 0;
                        committed = true;
                        continue;
                    }
                    Op::LoadLocal(_) | Op::Const(_) | Op::LoadName(..) => {}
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
                        if depth >= views.floor() + 2 => {}
                    Op::Lt | Op::Le | Op::Gt | Op::Ge | Op::JumpIfFalse(_) => {}
                    _ => return None,
                }
            }
            if let Some((_, base)) = pending {
                // A failed argument conversion resumes at the name load.
                // No prior argument may have changed any state.
                if depth < base
                    || !matches!(
                        ops[pc],
                        Op::LoadLocal(_)
                            | Op::Const(_)
                            | Op::Add
                            | Op::Sub
                            | Op::Mul
                            | Op::Div
                            | Op::BitAnd
                            | Op::BitOr
                            | Op::BitXor
                            | Op::Shl
                            | Op::Shr
                            | Op::UShr
                            | Op::InlineGuard(..)
                            | Op::CallWithThis(1, _)
                    )
                {
                    return None;
                }
            }
            if tested && pending.is_none() && call.is_none() {
                if let [Op::LoadLocal(receiver), Op::GetMethod(..), Op::LoadLocal(arg), Op::InlineGuard(..), ..] =
                    ops[pc..jump]
                {
                    let expr = super::ssa::LoopExpr::parse(chunk, pc + 3, Some((receiver, arg)))?;
                    if receiver == arg || expr.exit > jump {
                        return None;
                    }
                    objects.push(receiver);
                    if expr.invariant() {
                        objects.push(arg);
                        homes = 1;
                    } else {
                        if !slots.contains(&arg) {
                            slots.push(arg);
                        }
                        homes = expr.fields();
                        peak = peak.max(depth + expr.width);
                    }
                    skip = expr.exit;
                    call = Some(Call {
                        load: pc,
                        guard: pc + 3,
                        base: depth,
                        exit: skip,
                        body: Body::Method(expr, arg),
                    });
                    depth += 1;
                    peak = peak.max(depth);
                    continue;
                }
            }
            match ops[pc] {
                Op::LoadLocal(s) | Op::StoreLocal(s) | Op::UpdateLocal(s, _)
                    if !slots.contains(&s) =>
                {
                    slots.push(s);
                }
                _ => {}
            }
            match ops[pc] {
                Op::Const(k) => {
                    chunk.jit_const_num(k)?;
                    depth += 1;
                }
                Op::LoadLocal(_) => depth += 1,
                Op::GetPropLocal(slot, ..) => {
                    inputs.push(Input {
                        pc,
                        receiver: Some(slot),
                        end: pc,
                        indexed: false,
                    });
                    depth += 1;
                }
                Op::GetProp(..)
                    if pc > head
                        && matches!(ops[pc - 1], Op::GetPropLocal(..) | Op::GetProp(..)) =>
                {
                    inputs.last_mut()?.end = pc;
                }
                Op::LoadNameForCall(..) if tested && call.is_none() => {
                    pending = Some((pc, depth));
                }
                Op::InlineGuard(..) => {
                    let (load, base) = pending.take()?;
                    if !matches!(ops[load], Op::LoadNameForCall(..)) {
                        return None;
                    }
                    let expr = super::ssa::LoopExpr::parse(chunk, pc, None)?;
                    if depth != base + expr.argc || expr.exit > jump {
                        return None;
                    }
                    peak = peak.max(base + expr.width);
                    depth = base + 1;
                    skip = expr.exit;
                    call = Some(Call {
                        load,
                        guard: pc,
                        base,
                        exit: expr.exit,
                        body: Body::Inline(expr),
                    });
                }
                Op::LoadName(..)
                    if tested
                        && call.is_none()
                        && matches!(ops.get(pc + 1), Some(Op::GetMethod(..))) =>
                {
                    let (Source::Live(live), Op::GetMethod(key, _)) = (chunk, ops[pc + 1]) else {
                        return None;
                    };
                    if live.jit_name(key) != "sqrt" {
                        return None;
                    }
                    pending = Some((pc, depth));
                    skip = pc + 2;
                }
                Op::CallWithThis(1, _) => {
                    let (load, base) = pending.take()?;
                    if !matches!(ops[load], Op::LoadName(..)) || depth != base + 1 {
                        return None;
                    }
                    call = Some(Call {
                        load,
                        guard: pc,
                        base,
                        body: Body::Sqrt,
                        exit: pc + 1,
                    });
                }
                Op::LoadName(..) => {
                    inputs.push(Input {
                        pc,
                        receiver: None,
                        end: pc,
                        indexed: false,
                    });
                    depth += 1;
                }
                Op::UpdateNameCached(_, _, UpdKind::IncDiscard | UpdKind::DecDiscard) if tested => {
                    inputs.push(Input {
                        pc,
                        receiver: None,
                        end: pc,
                        indexed: false,
                    });
                    write = true;
                    peak = peak.max(depth + 1);
                }
                Op::SetPropLocalDrop(s, key, _) if tested => {
                    let input = inputs.first()?;
                    if write
                        || input.pc != input.end
                        || chunk.site(pc).cache == 0
                        || !matches!(ops[input.pc], Op::GetPropLocal(r, k, _) if s == r && k == key)
                    {
                        return None;
                    }
                    write = true;
                    depth = depth.checked_sub(1)?;
                }
                Op::StoreLocal(_) if tested => depth = depth.checked_sub(1)?,
                Op::UpdateLocal(_, UpdKind::IncDiscard | UpdKind::DecDiscard) if tested => {
                    peak = peak.max(depth + 1);
                }
                Op::GetElem if depth >= 2 => {
                    // Keep only borrowed field receivers. An index load with
                    // no effects lets a miss resume at the original field read
                    // without materializing a borrowed pointer on the JS stack.
                    let input = inputs.last_mut()?;
                    if input.receiver.is_none()
                        || input.end + 2 != pc
                        || !matches!(ops[pc - 1], Op::LoadLocal(_) | Op::Const(_))
                    {
                        return None;
                    }
                    input.indexed = true;
                    depth -= 1;
                }
                Op::Mod if depth >= 2 => {
                    peak = peak.max(depth + 1);
                    depth -= 1;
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
                    if depth >= 2 =>
                {
                    depth -= 1
                }
                Op::Lt | Op::Le | Op::Gt | Op::Ge if depth == 2 && !tested => {
                    if pc + 1 >= jump
                        || !matches!(ops[pc+1], Op::JumpIfFalse(t) if t as usize == jump + 1)
                    {
                        return None;
                    }
                    depth = 0;
                }
                Op::JumpIfFalse(_)
                    if pc > head && matches!(ops[pc - 1], Op::Lt | Op::Le | Op::Gt | Op::Ge) =>
                {
                    tested = true
                }
                _ => return None,
            }
            peak = peak.max(depth);
        }
        // Only one externally visible location may be written. With no other
        // heap inputs, aliasing cannot make a hoisted read stale.
        let regs = if !memory && inputs.is_empty() && call.is_none() {
            // Conversion, remainder and side-exit templates address only
            // XMM0..7. High registers are reserved for locals and literals.
            let needed = peak as usize + slots.len();
            if peak > 8 || needed > LOCAL_REGS as usize {
                return None;
            }
            needed as u8
        } else {
            8
        };
        if memory && (!views.valid(&slots) || peak > 4 || slots.len() + inputs.len() > 2) {
            return None;
        }
        if pending.is_some()
            || (call.is_some() && !inputs.is_empty())
            || !tested
            || depth != 0
            || (write && (inputs.len() != 1 || inputs[0].indexed))
            || peak as usize + slots.len() + inputs.len() + homes > regs as usize
            || objects.iter().any(|s| slots.contains(s))
            || inputs
                .iter()
                .any(|i| i.receiver.is_some_and(|s| slots.contains(&s)))
        {
            return None;
        }
        Some(Self {
            views,
            call,
            slots,
            inputs,
            write,
            regs,
        })
    }

    fn input(&self, index: usize) -> u8 {
        self.regs - 1 - (self.slots.len() + index) as u8
    }

    fn reg(&self, slot: u16) -> u8 {
        self.regs - 1 - self.slots.iter().position(|&s| s == slot).unwrap() as u8
    }

    fn flush(&self, a: &mut Asm) {
        if self.write {
            // r8 holds the guarded address throughout the loop. Canonicalize
            // NaNs before writing a potentially packed property.
            let src = self.input(0);
            let ordered = a.label();
            a.bytes(&[0x66, 0x48, 0x0f, 0x7e, 0xc2 | src << 3]);
            a.bytes(&[0x66, 0x0f, 0x2e, 0xc0 | src << 3 | src]);
            a.jcc(0x8b, ordered);
            a.bytes(&[0x48, 0xba]);
            a.bytes(&crate::value::PACK_CANON_NAN.to_le_bytes());
            a.bind(ordered);
            a.bytes(&[0x49, 0x89, 0x10]);
        }
        for &slot in &self.slots {
            frame_number(a, 0x11, self.reg(slot), slot);
        }
    }
}

// Win64 requires preservation of XMM6..15.
const LOCAL_REGS: u8 = if cfg!(windows) { 6 } else { 16 };

pub(super) fn frame_number(a: &mut Asm, opcode: u8, reg: u8, slot: u16) {
    let rex = 0x41 | (reg >> 3) << 2;
    a.mem(
        &[0xf2, rex, 0x0f, opcode],
        0x87 | (reg & 7) << 3,
        i32::from(slot) * 16 + 8,
    );
}

// Register-register SSE2. The REX prefix follows the mandatory prefix.
pub(super) fn xmm(a: &mut Asm, prefix: u8, opcode: u8, dst: u8, src: u8) {
    a.bytes(&[prefix]);
    let rex = 0x40 | (dst >> 3) << 2 | (src >> 3);
    if rex != 0x40 {
        a.bytes(&[rex]);
    }
    a.bytes(&[0x0f, opcode, 0xc0 | (dst & 7) << 3 | (src & 7)]);
}

pub(super) fn arithmetic(op: Op) -> Option<u8> {
    match op {
        Op::Add => Some(0x58),
        Op::Sub => Some(0x5c),
        Op::Mul => Some(0x59),
        Op::Div => Some(0x5e),
        _ => None,
    }
}

pub(super) fn constant(a: &mut Asm, dst: u8, bits: u64) {
    if bits == 0 {
        xmm(a, 0x66, 0x57, dst, dst); // xorpd produces positive zero
        return;
    }
    a.bytes(&[0x48, 0xb8]); // movabs rax,bits
    a.bytes(&bits.to_le_bytes());
    a.bytes(&[
        0x66,
        0x48 | (dst >> 3) << 2,
        0x0f,
        0x6e,
        0xc0 | (dst & 7) << 3,
    ]); // movq xmm,rax
}

pub(super) fn emit(
    a: &mut Asm,
    chunk: &Source<'_>,
    layout: &crate::value::JitLayout,
    pcs: &[usize],
    head: usize,
    jump: usize,
    interruptible: bool,
    name_probe: Option<usize>,
    borrow: Option<usize>,
    reads: &mut Option<(usize, usize)>,
    stores: &mut Option<(usize, usize, usize, usize)>,
) -> bool {
    if head >= jump || jump + 1 >= pcs.len() {
        return false;
    }
    #[cfg(not(windows))]
    if !interruptible && layout.valid && jump - head <= 160 {
        if let Some(plan) = masked::Plan::parse(chunk, head, jump) {
            plan.emit(a, chunk, layout, pcs[head], pcs[jump], pcs[jump + 1]);
            return true;
        }
    }
    if jump - head > 64 {
        return false;
    }
    if chunk.site(jump).affine_loop {
        // Safe with execution controls too: Affine::repeat halves its u32
        // trip count each step, so even the largest loop takes at most 32 steps.
        // The bytecode plan is owned by the active chunk. Only the PC
        // crosses the background compiler boundary.
        #[cfg(not(windows))]
        a.bytes(&[0x4c, 0x89, 0xe7, 0xbe]); // rdi=ctx, esi=jump
        #[cfg(windows)]
        a.bytes(&[0x48, 0x83, 0xec, 32, 0x4c, 0x89, 0xe1, 0xba]);
        a.bytes(&(jump as u32).to_le_bytes());
        a.bytes(&[0x48, 0xb8]);
        a.bytes(&(crate::bytecode::Chunk::jit_affine_loop as *const () as usize).to_le_bytes());
        a.bytes(&[0xff, 0xd0]);
        #[cfg(windows)]
        a.bytes(&[0x48, 0x83, 0xc4, 32]);
        a.bytes(&[0x84, 0xc0]); // test al,al
        a.jcc(0x85, pcs[jump + 1]);
        // Keep existing numeric lowering for unsupported entry values.
    }
    #[cfg(not(windows))]
    if !interruptible && layout.valid {
        if let Some(plan) = words::Plan::parse(chunk, head, jump) {
            plan.emit(a, chunk, layout, pcs[head], pcs[jump], pcs[jump + 1]);
            return true;
        }
        if let Some(plan) = super::ssa::stencil::Stencil::parse(chunk, head, jump) {
            let mut views = views::Views::default();
            views.access(head, Some(plan.input), 0).unwrap();
            views.access(jump, Some(plan.output), 0).unwrap();
            if views.guard(a, chunk, layout, borrow, pcs[head]) {
                plan.emit(a, pcs[head], pcs[jump], pcs[jump + 1]);
                return true;
            }
        }
    }
    let Some(plan) = Plan::build(chunk, head, jump) else {
        return false;
    };
    // Only local arithmetic has no heap dependencies, helper calls or
    // internal range loops. Its double templates leave r10 free throughout.
    let local_only = !plan.views.active() && plan.inputs.is_empty() && plan.call.is_none();
    if interruptible && !local_only {
        return false;
    }
    if !guards::emit(a, chunk, layout, &plan, pcs[head], name_probe) {
        return false;
    }
    if !plan.views.guard(a, chunk, layout, borrow, pcs[head]) {
        return false;
    }
    for &slot in &plan.slots {
        let off = i32::from(slot) * 16;
        a.load_byte_r15(off);
        a.bytes(&[0x83, 0xf8, 4]); // Number
        a.jcc(0x85, pcs[head]);
        frame_number(a, 0x10, plan.reg(slot), slot);
    }
    let double_entry = a.label();
    let exit = a.label();
    let mut bailouts = Vec::new();
    let interrupted = a.label();
    if plan.views.active() {
        plan.views
            .range(a, chunk, &plan, head, jump, double_entry, exit, interrupted);
    }
    if interruptible {
        // One ordinary iteration has already run since the last header poll.
        // Use a separate budget, independent of the JS induction variable
        // (which can be fractional, infinite or make no progress).
        a.bytes(&[0x41, 0xba]); // mov r10d, 63
        a.bytes(&63u32.to_le_bytes());
    } else if local_only {
        integer::emit(
            a,
            chunk,
            &plan,
            &chunk.jit_ops()[head..jump],
            double_entry,
            exit,
            interrupted,
        );
    }
    // Integer speculation can branch directly to the double path. Bind
    // its fallback before materializing literals, outside the hot backedge.
    a.bind(double_entry);
    let mut constants = Vec::new();
    if local_only {
        for &op in &chunk.jit_ops()[head..jump] {
            let reg = plan.regs + constants.len() as u8;
            if reg == LOCAL_REGS {
                break;
            }
            let bits = match op {
                Op::Const(k) => chunk.jit_const_num(k).unwrap(),
                Op::UpdateLocal(..) => 1f64.to_bits(),
                _ => continue,
            };
            if bits != 0 && !constants.contains(&bits) {
                constant(a, reg, bits);
                constants.push(bits);
            }
        }
    }
    let literal = |bits| {
        constants
            .iter()
            .position(|&b| b == bits)
            .map(|i| plan.regs + i as u8)
    };
    let retry = a.label();
    let start = a.label();
    a.bind(start);
    let mut fused = false;
    let mut depth = 0u8;
    for pc in head..jump {
        if let Some(call) = &plan.call {
            if matches!(call.body, Body::Method(..)) && (call.load..call.guard).contains(&pc) {
                continue;
            }
            if pc == call.load || (matches!(call.body, Body::Sqrt) && pc == call.load + 1) {
                continue;
            }
            if pc == call.guard {
                match &call.body {
                    Body::Inline(expr) => expr.emit(a, call.base, None),
                    Body::Method(expr, arg) => {
                        let src = if expr.invariant() { 0 } else { plan.reg(*arg) };
                        expr.emit(a, call.base, Some((plan.input(0), src)));
                    }
                    Body::Sqrt => a.bytes(&[0xf2, 0x0f, 0x51, 0xc0 | call.base << 3 | call.base]),
                }
                depth = call.base + 1;
            }
            if (call.guard..call.exit).contains(&pc) {
                continue;
            }
        }
        let op = chunk.jit_ops()[pc];
        if fused {
            fused = false;
            continue;
        }
        // Consume a local or invariant RHS directly. Neither bytecode can
        // throw after the entry guards, and the stack depth is unchanged.
        let resident = match op {
            Op::LoadLocal(s) if local_only => Some(plan.reg(s)),
            Op::Const(k) if local_only => literal(chunk.jit_const_num(k).unwrap()),
            _ => None,
        };
        if let Some(src) = resident {
            if let Some(opcode) = arithmetic(chunk.jit_ops()[pc + 1]) {
                xmm(a, 0xf2, opcode, depth - 1, src);
                fused = true;
            } else {
                xmm(a, 0x66, 0x28, depth, src);
                depth += 1;
            }
            continue;
        }
        match op {
            Op::Const(k) => {
                constant(a, depth, chunk.jit_const_num(k).unwrap());
                depth += 1;
            }
            Op::GetElem | Op::GetElemLocal(_) if plan.views.active() => {
                plan.views.select(a, pc);
                super::scalar::read(a, reads, true, depth - 1, retry);
            }
            Op::SetElemDrop | Op::SetElemLocalDrop(_) => {
                plan.views.select(a, pc);
                super::scalar::store(a, stores, true, retry);
                depth = 0;
            }
            Op::LoadName(..) if plan.views.active() && !plan.inputs.iter().any(|i| i.pc == pc) => {}
            Op::GetProp(..) => {} // folded into the root load
            Op::GetPropLocal(..) | Op::LoadName(..) => {
                let index = plan.inputs.iter().position(|i| i.pc == pc).unwrap();
                let src = plan.input(index);
                a.bytes(&[0x66, 0x0f, 0x28, 0xc0 | depth << 3 | src]);
                depth += 1;
            }
            Op::LoadLocal(s) => {
                a.bytes(&[0x66, 0x0f, 0x28, 0xc0 | depth << 3 | plan.reg(s)]); // movapd
                depth += 1;
            }
            Op::StoreLocal(s) => {
                depth -= 1;
                xmm(a, 0x66, 0x28, plan.reg(s), depth);
            }
            Op::SetPropLocalDrop(..) => {
                depth -= 1;
                a.bytes(&[0x66, 0x0f, 0x28, 0xc0 | plan.input(0) << 3 | depth]);
            }
            Op::UpdateLocal(_, kind) | Op::UpdateNameCached(_, _, kind) => {
                let dst = match op {
                    Op::UpdateLocal(s, _) => plan.reg(s),
                    _ => plan.input(0),
                };
                let one = literal(1f64.to_bits()).unwrap_or_else(|| {
                    constant(a, depth, 1f64.to_bits());
                    depth
                });
                let opcode = if matches!(kind, UpdKind::IncDiscard) {
                    0x58
                } else {
                    0x5c
                };
                xmm(a, 0xf2, opcode, dst, one);
            }
            Op::GetElem => {
                let receiver = plan
                    .inputs
                    .iter()
                    .find(|i| i.indexed && i.end + 2 == pc)
                    .unwrap();
                let slow = a.label();
                bailouts.push((slow, receiver.pc, depth - 2));
                depth -= 1;
                super::typed::expression(a, layout, depth - 1, slow);
            }
            Op::Mod => {
                let slow = a.label();
                bailouts.push((slow, pc, depth));
                // A constant positive integer needs no runtime divisor
                // conversion. The RHS stays live for the exact side exit.
                let divisor = match chunk.jit_ops()[pc - 1] {
                    Op::Const(k) if plan.call.is_none() => {
                        chunk.jit_const_num(k).and_then(|bits| {
                            let f = f64::from_bits(bits);
                            let d = f as i32;
                            (d > 0 && f == f64::from(d)).then_some(d as u32)
                        })
                    }
                    _ => None,
                };
                // Guard the divisor first so either sign of zero can keep
                // its original dividend bits on success. The signed check
                // also excludes the conversion sentinel for unordered inputs.
                for (reg, src) in [(1, depth - 1), (0, depth - 2)] {
                    if reg == 1 && divisor.is_some() {
                        continue;
                    }
                    a.bytes(&[0xf2, 0x0f, 0x2c, 0xc0 | reg << 3 | src]);
                    a.bytes(&[0x85, 0xc0 | reg << 3 | reg]);
                    a.jcc(if reg == 1 { 0x8e } else { 0x88 }, slow);
                    a.bytes(&[0xf2, 0x0f, 0x2a, 0xc0 | depth << 3 | reg]);
                    a.bytes(&[0x66, 0x0f, 0x2e, 0xc0 | depth << 3 | src]);
                    a.jcc(0x85, slow);
                }
                let zero = a.label();
                a.bytes(&[0x85, 0xc0]);
                a.jcc(0x84, zero);
                match divisor {
                    Some(d) if d.is_power_of_two() => {
                        a.bytes(&[0x89, 0xc2, 0x81, 0xe2]);
                        a.bytes(&(d - 1).to_le_bytes());
                    }
                    Some(d) => {
                        // The high half of n * ceil(2^64/d) is floor(n/d).
                        // Rounding up introduces error < n/2^64 < 1/d for
                        // these i32 inputs, too small to cross an integer.
                        let reciprocal = u64::MAX / u64::from(d) + 1;
                        a.bytes(&[0x89, 0xc1, 0x48, 0xba]); // save n in ecx
                        a.bytes(&reciprocal.to_le_bytes());
                        a.bytes(&[0x48, 0xf7, 0xe2, 0x69, 0xd2]); // mul rdx; imul edx,edx,-d
                        a.bytes(&(-(d as i32)).to_le_bytes());
                        a.bytes(&[0x01, 0xca]);
                    }
                    None => a.bytes(&[0x31, 0xd2, 0xf7, 0xf1]),
                }
                depth -= 1;
                a.bytes(&[0xf2, 0x0f, 0x2a, 0xc2 | (depth - 1) << 3]);
                a.bind(zero);
            }
            Op::Add | Op::Sub | Op::Mul | Op::Div => {
                depth -= 1;
                xmm(a, 0xf2, arithmetic(op).unwrap(), depth - 1, depth);
            }
            Op::BitAnd | Op::BitOr | Op::BitXor | Op::Shl | Op::Shr | Op::UShr => {
                if plan.views.active() {
                    depth -= 1;
                    a.checked_bitop(&op, depth - 1, depth, depth - 1, retry);
                    continue;
                }
                let slow = a.label();
                if let Some(call) = plan
                    .call
                    .as_ref()
                    .filter(|c| (c.load..c.guard).contains(&pc))
                {
                    bailouts.push((slow, call.load, call.base));
                } else {
                    bailouts.push((slow, pc, depth));
                }
                depth -= 1;
                a.checked_bitop(&op, depth - 1, depth, depth - 1, slow);
            }
            Op::Lt | Op::Le | Op::Gt | Op::Ge => {
                // Compare as > or >= so unordered always takes the false edge.
                let swap = matches!(op, Op::Lt | Op::Le);
                a.bytes(&[0x66, 0x0f, 0x2e, if swap { 0xc8 } else { 0xc1 }]);
                a.jcc(
                    if matches!(op, Op::Lt | Op::Gt) {
                        0x86
                    } else {
                        0x82
                    },
                    exit,
                );
                depth = 0;
            }
            Op::JumpIfFalse(_) => {}
            _ => unreachable!(),
        }
    }
    a.bytes(&[0x49, 0x8b, 0x84, 0x24]);
    a.bytes(&(crate::jit::JIT_CTX_INTERRUPT_OFF as u32).to_le_bytes());
    a.bytes(&[0x80, 0x38, 0x00]);
    a.jcc(0x85, interrupted);
    if interruptible {
        a.bytes(&[0x41, 0xff, 0xca]); // dec r10d
        a.jcc(0x85, start);
    } else {
        a.jmp(start);
    }
    a.bind(interrupted);
    plan.flush(a);
    // Re-enter through the normal poll with canonical slots and stack.
    // Jumping to the latch instead would reset the budget without polling.
    a.jmp(pcs[if interruptible { head } else { jump }]);
    a.bind(exit);
    plan.flush(a);
    a.jmp(pcs[jump + 1]);

    a.bind(retry);
    if plan.views.active() {
        plan.flush(a);
        a.jmp(pcs[head]);
    }
    // Resume at the failing operation, preserving earlier writes and any
    // partially evaluated expression above the original operand stack.
    for (label, pc, depth) in bailouts {
        a.bind(label);
        plan.flush(a);
        for reg in 0..depth {
            a.mov_pair_imm(4, 0);
            a.store_pair_r13(0);
            a.bytes(&[0xf2, 0x41, 0x0f, 0x11, 0x45 | reg << 3, 8]);
            a.add_sp(16);
        }
        a.jmp(pcs[pc]);
    }
    true
}
