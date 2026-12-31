//! Read-only strided reductions. The shared plan proves the physical
//! range of each stream before we borrow pointers or update any local.
use super::*;
type Kernel = unsafe extern "C" fn(*mut Value, *const View, usize);
unsafe extern "C" fn run(raw: *mut JitCtx, p: *const Guards, kernel: Kernel) -> u32 {
    let Guards::Affine(g) = &*p else { return 0 };
    let ctx = &*raw;
    if ctx.slots_packed || ctx.opstat_enabled || ctx.callstat_enabled {
        return 0;
    }
    let mut views = [[std::ptr::null_mut(); 3]; 4];
    let count = prepare_affine(ctx, g, views.as_mut_ptr());
    if count == 0 {
        return 0;
    }
    if count != usize::MAX {
        let counter = ctx.slots.add(g.counter as usize);
        let Value::Num(start) = *counter else {
            unreachable!()
        };
        kernel(ctx.slots, views.as_ptr(), count);
        counter.write(Value::Num(start + count as f64));
        memo::finish(raw, g);
    }
    1
}
pub(super) fn emit(
    a: &mut Asm,
    s: &Source<'_>,
    pcs: &[usize],
    head: usize,
    end: usize,
    pins: &mut Pins,
) -> bool {
    let Some(plan) = Plan::build_with_stride(s, head, end, true) else {
        return false;
    };
    // Memo::plan requires at most four read-only streams, one positive
    // induction step, and no bitwise conversions or observable stores.
    if plan.guards.memo.is_none() || plan.guards.scalars.iter().any(|&slot| slot >= 2048) {
        return false;
    }
    debug_assert!(plan.peak <= 6); // expression registers d0..d5
    let mut body = Asm::new();
    for (i, stream) in plan.guards.streams.iter().enumerate() {
        let n = i as u32;
        body.ldr_imm(3 + n, 1, n * 24);
        if stream.index.scale.is_some() {
            body.ldr_imm(7 + n, 1, n * 24 + 8)
        } else {
            body.movz(7 + n, 1, 0)
        }
    }
    let top = body.new_label();
    body.bind(top);
    for inst in plan.code {
        match inst {
            Inst::Load(r, k) => body.ldr_d_imm(r.into(), 0, u32::from(k) * 16 + 8),
            Inst::Save(r, k) => body.str_d_imm(r.into(), 0, u32::from(k) * 16 + 8),
            Inst::Read(r, i) => body.ldr_d_imm(r.into(), 3 + i as u32, 0),
            Inst::Constant(r, bits) => {
                body.mov_imm64(11, bits);
                body.fmov_d_x(r.into(), 11);
            }
            Inst::Binary(r, op) => {
                body.f_arith(arithmetic(op), r.into(), r.into(), u32::from(r) + 1)
            }
            _ => return false,
        }
    }
    for n in 0..plan.guards.streams.len() as u32 {
        body.add_shifted(3 + n, 3 + n, 7 + n, 3);
    }
    body.sub_imm(2, 2, 1);
    body.cbnz(2, true, top);
    body.ret();
    let pin = Box::new(Guards::Affine(plan.guards));
    enter(
        a,
        &*pin as *const Guards as u64,
        run as *const () as u64,
        pcs[end + 1],
        None,
        body.finish(),
    );
    pins.push(pin);
    true
}
