//! Rectangular maps from a dense numeric array into a byte view.
//! Prove the union of all shifted ranges before entering the first row.
//! The input and output have different storage classes, so stores cannot
//! invalidate loads. Preserve the original expression order, including NaNs.
use super::*;
use crate::value::TaKind;

#[derive(Clone, Copy, PartialEq)]
enum Input {
    Local(u16),
    Name(u32, u32),
}

enum Step {
    Read(u8, i32),
    Scalar(u8, u16),
    Constant(u8, u64),
    Binary(u8, u8),
}

pub(in crate::jit) struct Rect {
    row: u16,
    col: u16,
    index: u16,
    output: u16,
    input: Input,
    rows: usize,
    start: usize,
    end: usize,
    stride: usize,
    low: i32,
    high: i32,
    steps: Vec<Step>,
    shift: u8,
}

impl Rect {
    fn plan(src: &Source<'_>, head: usize, jump: usize) -> Option<Self> {
        use Op::*;
        let [LoadLocal(row), Const(rows), Lt, JumpIfFalse(exit), Tdz(c), Const(start), StoreLocal(col), LoadLocal(x), Const(end), Lt, JumpIfFalse(next), Tdz(t), LoadLocal(y), Const(stride), Mul, LoadLocal(xx), Add, StoreLocal(index), store @ .., UpdateLocal(inc, UpdKind::IncDiscard), Jump(back), UpdateLocal(outer, UpdKind::IncDiscard)] =
            src.jit_ops().get(head..jump)?
        else {
            return None;
        };
        let (output, dst, body) = match store {
            [LoadLocal(output), LoadLocal(dst), body @ .., SetElemDrop]
            | [LoadLocal(dst), body @ .., SetElemLocalDrop(output)] => (output, dst, body),
            _ => return None,
        };
        let vars = [*row, *col, *index];
        if row != y
            || row != outer
            || col != c
            || col != x
            || col != xx
            || col != inc
            || index != t
            || index != dst
            || row == col
            || vars[..2].contains(index)
            || vars.contains(output)
            || *exit as usize != jump + 1
            || *next as usize != jump - 1
            || *back as usize != head + 7
            || body.len() > 128
        {
            return None;
        }
        let num = |k| natural(f64::from_bits(src.jit_const_num(k)?));
        let (rows, start, end, stride) = (num(*rows)?, num(*start)?, num(*end)?, num(*stride)?);
        if start >= end || stride < end || rows.checked_mul(stride)? > u32::MAX as usize {
            return None;
        }
        let (mut rest, shift) = match body {
            [expr @ .., Const(k), Shr] => (expr, (num(*k)? & 31) as u8),
            _ => (body, 0),
        };
        let mut input = None;
        let mut steps = vec![];
        let (mut low, mut high) = (0, 0);
        let mut depth = 0u8;
        while let [op, tail @ ..] = rest {
            rest = tail;
            let r = depth;
            let step = match *op {
                Add | Sub | Mul | Div => {
                    depth = depth.checked_sub(2)?;
                    Step::Binary(
                        depth,
                        match *op {
                            Add => 0x58,
                            Sub => 0x5c,
                            Mul => 0x59,
                            _ => 0x5e,
                        },
                    )
                }
                Const(k) => Step::Constant(r, src.jit_const_num(k)?),
                LoadLocal(k)
                    if !vars.contains(&k)
                        && !matches!(tail.first(),Some(LoadLocal(s)) if s==index) =>
                {
                    Step::Scalar(r, k)
                }
                LoadLocal(_) | LoadName(..) => {
                    // A local base can be folded into GetElemLocal. A named
                    // base must resolve to the same binding on every read.
                    let (explicit, addr) = match *op {
                        LoadLocal(k) if k == *index => (None, tail),
                        LoadLocal(k) if !vars.contains(&k) => (Some(Input::Local(k)), tail),
                        LoadName(key, ic) => (Some(Input::Name(key, ic)), tail),
                        _ => return None,
                    };
                    let addr = if explicit.is_some() {
                        let [LoadLocal(s), more @ ..] = addr else {
                            return None;
                        };
                        if s != index {
                            return None;
                        }
                        more
                    } else {
                        addr
                    };
                    let (delta, read) = match addr {
                        [Const(k), sign @ (Add | Sub), read, more @ ..] => {
                            rest = more;
                            let n = i32::try_from(num(*k)?).ok()?;
                            (if matches!(sign, Sub) { -n } else { n }, read)
                        }
                        [read, more @ ..] => {
                            rest = more;
                            (0, read)
                        }
                        _ => return None,
                    };
                    let base = match (explicit, read) {
                        (Some(base), GetElem) => base,
                        (None, GetElemLocal(k)) if !vars.contains(k) => Input::Local(*k),
                        _ => return None,
                    };
                    if let Some(prev) = input {
                        if prev != base
                            && !matches!((prev,base),(Input::Name(a,_),Input::Name(b,_)) if a==b)
                        {
                            return None;
                        }
                    } else {
                        input = Some(base);
                    }
                    low = low.min(delta);
                    high = high.max(delta);
                    Step::Read(r, delta.checked_mul(8)?)
                }
                _ => return None,
            };
            depth += 1;
            if depth > 8 {
                return None;
            }
            steps.push(step);
        }
        if depth != 1 {
            return None;
        }
        Some(Self {
            row: *row,
            col: *col,
            index: *index,
            output: *output,
            input: input?,
            rows,
            start,
            end,
            stride,
            low,
            high,
            steps,
            shift,
        })
    }
}

// Row arguments are source, destination, local slots and first linear index.
#[cfg(lumen_arm64)]
type Row = extern "C" fn(*const u8, *mut u8, *const Value, usize);
#[cfg(lumen_x64)]
type Row = extern "sysv64" fn(*const u8, *mut u8, *const Value, usize);

crate::jit::kernels::kernel! {
unsafe fn enter(raw: *mut JitCtx, p: *const Rect, kernel: Row) -> u32 {
    u32::from(run(&*raw, &*p, kernel).is_some())
}
}

unsafe fn run(ctx: &JitCtx, p: &Rect, kernel: Row) -> Option<()> {
    let slots = std::slice::from_raw_parts(ctx.slots, ctx.n_slots);
    let Value::Num(y) = slots[p.row as usize] else {
        return None;
    };
    let y = natural(y)?;
    if y >= p.rows {
        return None;
    }
    for step in &p.steps {
        if let Step::Scalar(_, s) = *step {
            if !matches!(slots[s as usize], Value::Num(_)) {
                return None;
            }
        }
    }
    let i = &mut *ctx.interp;
    let source = match p.input {
        Input::Local(k) => slots[k as usize].clone(),
        Input::Name(_, ic) => {
            if ctx.env_raw.is_null() {
                return None;
            }
            let env = ManuallyDrop::new(Rc::from_raw(ctx.env_raw.cast()));
            (*ctx.chunk).name_ic_hit(i, &env, ic)?
        }
    };
    let Value::Obj(o) = source else { return None };
    let mut obj = o.try_borrow_mut().ok()?;
    if !obj.ic_plain.get() || !matches!(obj.exotic, Exotic::Array) {
        return None;
    }
    // The plan bounds rows*stride to uint32 and end <= stride. Both
    // coordinates and every shifted index are exact doubles throughout.
    let first = y * p.stride + p.start;
    let end = (p.rows - 1) * p.stride + p.end;
    first.checked_add_signed(p.low as isize)?;
    let view = obj
        .props
        .jit_numeric_range(0, end + p.high as usize, false)?;
    let Value::Obj(out) = &slots[p.output as usize] else {
        return None;
    };
    let (dest, kind) = i.typed_loop_range(out, 0, end, true)?;
    if !matches!(kind, TaKind::U8 | TaKind::I8) {
        return None;
    }
    for row in y..p.rows {
        kernel(view[0], dest, ctx.slots, row * p.stride + p.start);
    }
    #[cfg(test)]
    TRIPS.set(TRIPS.get() + (p.rows - y) * (p.end - p.start));
    for (slot, v) in [(p.row, p.rows), (p.col, p.end), (p.index, end - 1)] {
        *ctx.slots.add(slot as usize) = Value::Num(v as f64);
    }
    Some(())
}

pub(super) fn emit(
    a: &mut Asm,
    src: &Source<'_>,
    pcs: &[usize],
    head: usize,
    jump: usize,
    pins: &mut Pins,
) -> bool {
    let Some(plan) = Rect::plan(src, head, jump) else {
        return false;
    };
    let pin = Box::new(Guards::Rect(plan));
    let Guards::Rect(p) = &*pin else {
        unreachable!()
    };
    emit_row(a, p, pcs[jump + 1]);
    pins.push(pin);
    true
}

#[cfg(lumen_arm64)]
fn emit_row(a: &mut Asm, p: &Rect, exit: usize) {
    // x0/x1 advance through the input and output. x2 holds the slots,
    // x3 is the first linear index and w4 counts the remaining columns.
    let mut k = Asm::new();
    k.add_shifted(0, 0, 3, 3);
    k.add_shifted(1, 1, 3, 0);
    k.mov_imm64(4, (p.end - p.start) as u64);
    let repeat = k.new_label();
    k.bind(repeat);
    for step in &p.steps {
        match *step {
            Step::Read(r, delta) => load_double(&mut k, r.into(), 0, delta),
            Step::Scalar(r, s) => load_double(&mut k, r.into(), 2, i32::from(s) * 16 + 8),
            Step::Constant(r, bits) => {
                k.mov_imm64(5, bits);
                k.fmov_d_x(r.into(), 5);
            }
            Step::Binary(r, op) => {
                k.f_arith(super::arithmetic(op), r.into(), r.into(), u32::from(r) + 1);
            }
        }
    }
    truncate_word(&mut k);
    if p.shift != 0 {
        k.asr_imm_w(5, 5, p.shift.into());
    }
    k.strb_imm(5, 1, 0);
    k.add_imm(0, 0, 8);
    k.add_imm(1, 1, 1);
    k.subs_imm_w(4, 4, 1);
    k.b_cond(crate::jit::C_NE, repeat);
    k.ret();
    super::enter(
        a,
        p as *const Rect as u64,
        enter as *const () as u64,
        exit,
        None,
        k.finish(),
    );
}

#[cfg(lumen_arm64)]
fn load_double(k: &mut Asm, dst: u32, base: u32, offset: i32) {
    if (-256..256).contains(&offset) {
        k.ldur_d(dst, base, offset);
    } else if (0..32768).contains(&offset) {
        k.ldr_d_imm(dst, base, offset as u32);
    } else {
        k.mov_imm64(5, i64::from(offset / 8) as u64);
        k.ldr_d_lsl3(dst, base, 5);
    }
}

#[cfg(lumen_arm64)]
fn truncate_word(k: &mut Asm) {
    // ToInt32(d0) in w5. FCVTZS saturates at the signed limits, so for
    // |x| >= 2^63 reconstruct the low word from the significand. At 2^84
    // the spacing is already 2^32. Nonfinite values also convert to zero.
    let done = k.new_label();
    k.fcvtzs_x_d(5, 0);
    k.fmov_x_d(6, 0);
    k.lsl_imm(7, 6, 1);
    k.lsr_imm(7, 7, 53);
    k.cmp_imm_x(7, 1023 + 63);
    k.b_cond(crate::jit::C_LO, done);
    k.mov_w(5, 31);
    k.cmp_imm_x(7, 1023 + 84);
    k.b_cond(crate::jit::C_HS, done);
    k.sub_imm(7, 7, 1023 + 52);
    k.shift_w(0, 5, 6, 7);
    k.cmp_imm_x(6, 0);
    k.b_cond(crate::jit::C_GE, done);
    k.sub_reg(5, 31, 5);
    k.bind(done);
}

#[cfg(lumen_x64)]
fn emit_row(a: &mut Asm, p: &Rect, exit: usize) {
    let miss = a.label();
    let kernel = a.label();
    a.bytes(&[0x4c, 0x89, 0xe7, 0x48, 0xbe]); // ctx, plan
    a.bytes(&(p as *const Rect as usize).to_le_bytes());
    a.bytes(&[0x48, 0x8d, 0x15]);
    a.rel32(kernel);
    a.bytes(&[0x48, 0xb8]);
    a.bytes(&(enter as *const () as usize).to_le_bytes());
    a.bytes(&[0xff, 0xd0, 0x85, 0xc0]);
    a.jcc(0x84, miss);
    a.jmp(exit);
    a.bind(kernel);
    // Keep slots, index and remaining count out of truncate's scratch registers.
    a.bytes(&[0x49, 0x89, 0xd0, 0x49, 0x89, 0xc9, 0x41, 0xbb]); // r8=rdx,r9=rcx,r11d=width
    a.bytes(&((p.end - p.start) as u32).to_le_bytes());
    let repeat = a.label();
    a.bind(repeat);
    for step in &p.steps {
        match *step {
            Step::Read(r, delta) => {
                a.bytes(&[0xf2, 0x42, 0x0f, 0x10, 0x84 | r << 3, 0xcf]); // [rdi+r9*8+delta]
                a.bytes(&delta.to_le_bytes());
            }
            Step::Scalar(r, k) => a.mem(
                &[0xf2, 0x41, 0x0f, 0x10],
                0x80 | r << 3,
                i32::from(k) * 16 + 8,
            ),
            Step::Constant(r, bits) => super::super::numeric_loop::constant(a, r, bits),
            Step::Binary(r, op) => a.bytes(&[0xf2, 0x0f, op, 0xc0 | r << 3 | (r + 1)]),
        }
    }
    truncate(a, 0, false);
    if p.shift != 0 {
        a.bytes(&[0xc1, 0xf8, p.shift]);
    }
    a.bytes(&[0x42, 0x88, 0x04, 0x0e, 0x49, 0xff, 0xc1, 0x41, 0xff, 0xcb]); // [rsi+r9]=al; inc r9; dec r11d
    a.jcc(0x85, repeat);
    a.bytes(&[0xc3]);
    a.bind(miss);
}

#[test]
fn rectangular_byte_stores_guard_ranges_and_observable_reads() {
    use crate::{bytecode::Tier, Completion, Engine};
    let mut engine = Engine::new();
    engine.set_tier(Tier::Jit);
    engine.set_tier_threshold(0);
    TRIPS.set(0);
    let result = engine
        .eval(
            r#"
        let data = Array.from({length: 24}, (_, i) => i * 5);
        function map(out, bias) {
            for (let row = 1; row < 4; row++)
                for (let col = 1; col < 5; col++) {
                    const at = row * 6 + col;
                    out[at] = (data[at-2] - data[at+1] * 2 + bias) >> 1;
                }
        }
        let buf = new Uint8Array(26);
        let view = buf.subarray(2);
        for(let n=0;n<40;n++) map(view, 1);
        [buf[8],buf[9],buf[12],buf[13],buf[24],buf[25]].join()
    "#,
            false,
        )
        .unwrap();
    assert!(matches!(result,Completion::Value(ref v) if v=="0,229,221,0,191,0"),);
    assert!(TRIPS.get() >= 12);
    let result = engine
        .eval(
            r#"
        let calls=0;
        Object.defineProperty(data, 5, {get(){calls++; return 13}});
        map(view,1);
        let first=view[7];
        data=[1,2];
        map(view,1);
        [calls,first,view[7],view[22]].join()
    "#,
            false,
        )
        .unwrap();
    assert!(matches!(result,Completion::Value(ref v) if v=="1,223,0,0"),);
}

#[test]
fn rectangular_offsets_and_wrapping_shifts() {
    use crate::{bytecode::Tier, Completion, Engine};
    let mut engine = Engine::new();
    engine.set_tier(Tier::Jit);
    engine.set_tier_threshold(0);
    TRIPS.set(0);
    let result = engine
        .eval(
            r#"
        const input = Array.from({length: 8300}, () => 0);
        const samples = [2**63 + 2048, -(2**63 + 2048), 2**84, Infinity,
                         -Infinity, NaN, -4096.75, 2**32 + 6144];
        for (let i = 0; i < samples.length; i++) input[i] = samples[i];
        input[4148] = 2048;
        input[8205] = 4096;
        function store(dst) {
            for (let y = 1; y < 2; y++)
                for (let x = 0; x < 10; x++) {
                    const j = y * 4100 + x;
                    dst[j] = (input[j - 4100] + input[j + 40] + input[j + 4096]) >> 11;
                }
        }
        const dst = new Int8Array(4110);
        for (let n = 0; n < 40; n++) store(dst);
        dst.subarray(4100).join()
    "#,
            false,
        )
        .unwrap();
    assert!(matches!(result, Completion::Value(ref v) if v == "1,-1,0,0,0,0,-2,3,1,2"));
    assert!(TRIPS.get() >= 10);
}
