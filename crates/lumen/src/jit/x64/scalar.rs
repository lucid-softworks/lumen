//! Evaluate side-effect-free numeric expressions in volatile XMM registers.
//! Each guard miss resumes at the first opcode with the original stack and
//! locals. Interior bytecode labels retain their normal, unfused entries.
use super::{Asm, Op, Source};

fn bitwise(op: Op) -> bool {
    matches!(
        op,
        Op::BitAnd | Op::BitOr | Op::BitXor | Op::Shl | Op::Shr | Op::UShr
    )
}

fn end(source: &Source<'_>, start: usize, named: bool) -> Option<usize> {
    let mut depth = 0;
    let mut operators = 0;
    let ops = source.jit_ops();
    for pc in start..ops.len().min(start + 24) {
        match ops[pc] {
            Op::Const(k) if source.jit_const_num(k).is_some() => depth += 1,
            Op::LoadLocal(_) => depth += 1,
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
                depth -= 1;
                operators += 1;
            }
            Op::GetElem if named && depth == 1 => return Some(pc),
            Op::SetElem | Op::SetElemDrop if named && depth == 2 => return Some(pc),
            Op::StoreLocal(_) if !named && depth == 1 && operators != 0 => return Some(pc),
            _ => return None,
        }
        if depth > 6 {
            return None;
        }
    }
    None
}

pub(super) fn emit(
    a: &mut Asm,
    source: &Source<'_>,
    pcs: &[usize],
    pc: usize,
    borrow: usize,
    element_stub: &mut Option<usize>,
    stores: &mut Option<(usize, usize)>,
) -> Option<usize> {
    let ops = source.jit_ops();
    let named = matches!(ops[pc], Op::LoadName(..));
    let start = pc + usize::from(named);
    let last = end(source, start, named)?;
    let exit = *pcs.get(last + 1)?;
    let miss = a.label();
    if named {
        let binding = source.site(pc).cache;
        if binding == 0 {
            a.bind(miss);
            return None;
        }
        // The name probe only accepts data properties and initialized
        // bindings. No call or mutation can invalidate this borrowed owner
        // during the numeric evaluation. r10 is untouched by checked_bitop.
        a.bytes(&[0x49, 0xb8]);
        a.bytes(&binding.to_le_bytes());
        a.bytes(&[0x48, 0xb8]);
        a.bytes(&borrow.to_le_bytes());
        a.bytes(&[0xff, 0xd0, 0x48, 0x85, 0xc0]);
        a.jcc(0x84, miss);
        a.bytes(&[0x49, 0x89, 0xc2]);
    }
    let mut depth = 0u8;
    let mut pos = start;
    while pos < last {
        match ops[pos] {
            Op::LoadLocal(slot) => {
                let off = i32::from(slot) * 16;
                a.mem(&[0x41, 0x80], 0xbf, off);
                a.bytes(&[4]);
                a.jcc(0x85, miss);
                a.mem(&[0xf2, 0x41, 0x0f, 0x10], 0x87 | depth << 3, off + 8);
                depth += 1;
            }
            Op::Const(k) => {
                let bits = source.jit_const_num(k).unwrap();
                if depth != 0 && bitwise(ops[pos + 1]) {
                    // The rhs is already a Number. Convert once at compile
                    // time and retain the normal large-value exit for lhs.
                    let dst = depth - 1;
                    a.bytes(&[0xf2, 0x48, 0x0f, 0x2c, 0xc0 | dst, 0x48, 0x83, 0xf8, 1]);
                    a.jcc(0x80, miss);
                    a.bytes(&[0xb9]);
                    a.bytes(&crate::eval::to_int32(f64::from_bits(bits)).to_le_bytes());
                    a.bitop_result(&ops[pos + 1], dst);
                    pos += 1;
                } else {
                    super::numeric_loop::constant(a, depth, bits);
                    depth += 1;
                }
            }
            op if bitwise(op) => {
                depth -= 1;
                a.checked_bitop(&op, depth - 1, depth, depth - 1, miss);
            }
            op => {
                let opcode = match op {
                    Op::Add => 0x58,
                    Op::Sub => 0x5c,
                    Op::Mul => 0x59,
                    Op::Div => 0x5e,
                    _ => unreachable!(),
                };
                depth -= 1;
                a.bytes(&[0xf2, 0x0f, opcode, 0xc0 | (depth - 1) << 3 | depth]);
            }
        }
        pos += 1;
    }
    match ops[last] {
        Op::StoreLocal(slot) => {
            let off = i32::from(slot) * 16;
            a.mem(&[0x41, 0x80], 0xbf, off);
            a.bytes(&[5]);
            a.jcc(0x83, miss); // old local needs drop
            a.mem(&[0x49, 0xc7], 0x87, off);
            a.bytes(&4u32.to_le_bytes());
            a.mem(&[0xf2, 0x41, 0x0f, 0x11], 0x87, off + 8);
        }
        Op::GetElem => {
            // The shared read leaf consumes r10 and xmm0, pushing a single
            // owned result only on success.
            a.bytes(&[0xe8]);
            let stub = *element_stub.get_or_insert_with(|| a.label());
            a.rel32(stub);
            a.bytes(&[0x85, 0xc0]);
            a.jcc(0x84, miss);
        }
        Op::SetElem | Op::SetElemDrop => {
            // The original ops require at least three free slots. Materialize
            // only two trivial Numbers for the borrowed store leaf.
            let (_, stub) = *stores.get_or_insert_with(|| (a.label(), a.label()));
            a.bytes(&[
                0x49, 0xc7, 0x45, 0, 4, 0, 0, 0, 0xf2, 0x41, 0x0f, 0x11, 0x45, 8,
            ]);
            a.bytes(&[
                0x49, 0xc7, 0x45, 16, 4, 0, 0, 0, 0xf2, 0x41, 0x0f, 0x11, 0x4d, 24,
            ]);
            a.add_sp(32);
            a.bytes(&[0xe8]);
            a.rel32(stub);
            a.add_sp(-32);
            a.bytes(&[0x85, 0xc0]);
            a.jcc(0x84, miss);
            if matches!(ops[last], Op::SetElem) {
                a.load_pair_r13(16);
                a.store_pair_r13(0);
                a.add_sp(16);
            }
        }
        _ => unreachable!(),
    }
    a.jmp(exit);
    a.bind(miss);
    Some(last + 1)
}

#[cfg(test)]
mod tests {
    use crate::{bytecode::Tier, Completion, Engine};

    #[test]
    fn scalar_exits_preserve_owners_and_evaluation_order() {
        let source = r#"
            var storage = new Int32Array(16);
            function write(i, x) { return storage[(i + 1) & 15] = (x * 2 + 1) >>> 0; }
            function read(i) { return storage[(i + 1) & 15]; }
            function arithmetic(x,y) { var v = (x * 2 + y) >> 3; return v; }
            function check(ok) { if (!ok) throw Error("expression"); }
            for (var i=0; i<200; ++i) {
                check(write(i,i) === 2*i+1 && read(i) === 2*i+1);
                check(arithmetic(i,i) === Math.floor(3*i/8));
            }
            check(arithmetic(2**64,1) === 0);
            check(arithmetic(0,"128") === 16);
            var before = storage, events = "";
            var key = { valueOf() { events += "k"; storage = []; return 2; } };
            var rhs = { valueOf() { events += "v"; return -1; } };
            check(write(key,rhs) === 4294967295 && before[3] === -1 && !storage.length);
            check(events === "kv");
            storage = new Proxy({}, {
                get(o,k) { events += "r"+k; return 12; },
                set(o,k,x) { events += "s"+k+x; return true; }
            });
            check(read(1) === 12 && write(2,3) === 7);
            check(events === "kvr2s37");
            var thrown;
            try { write(Symbol(),rhs); } catch(e) { thrown = e instanceof TypeError; }
            check(thrown && events === "kvr2s37");
            true
        "#;
        for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
            let mut engine = Engine::new();
            engine.set_tier(tier);
            engine.set_tier_threshold(0);
            match engine.eval(source, false).unwrap() {
                Completion::Value(v) => assert_eq!(v, "true", "{tier:?}"),
                Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
            }
        }
    }
}
