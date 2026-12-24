//! Lower counted loops over dense arrays. Affine streams validate their
//! entire range at the header. Computed indices use a checked access with
//! a precise side exit. Both keep loads and stores in source order.
#[path = "array_loop/contiguous.rs"]
mod contiguous;
#[path = "array_loop/countdown.rs"]
mod countdown;
#[path = "../kernels/arrays/dense.rs"]
mod dense;
#[path = "../kernels/arrays/fill.rs"]
mod fill;
#[path = "array_loop/indexed.rs"]
mod indexed;
#[path = "array_loop/integer.rs"]
mod integer;
#[path = "array_loop/jam.rs"]
mod jam;
#[path = "../kernels/arrays/memo.rs"]
mod memo;
#[path = "../kernels/arrays/nested.rs"]
pub(super) mod nested;
#[path = "../kernels/arrays/rect.rs"]
mod rect;
pub(super) use crate::jit::kernels::pair;

use super::{Asm, Op, Source, UpdKind};
use crate::{
    jit::JitCtx,
    value::{Exotic, JitLayout, Value},
};
use std::{mem::ManuallyDrop, rc::Rc};

// Machine code embeds pointers to these guards. Growing the vector
// must leave all previously emitted addresses valid.
#[allow(clippy::vec_box)]
pub(in crate::jit) type Pins = Vec<Box<Guards>>;

#[allow(
    clippy::large_enum_variant,
    reason = "Guards are already boxed in Pins to keep their addresses stable"
)]
pub(in crate::jit) enum Guards {
    Affine(Affine),
    Indexed(indexed::Data),
    Jam(jam::Nest),
    Rect(rect::Rect),
    Nested(nested::Plan),
    Dense(dense::Plan),
    Fill(fill::Fill),
    Pair(pair::Plan),
}

include!("../kernels/arrays/affine.rs");

// ToInt32 with no calls or side exits, even after earlier array writes.
// cvttsd2si returns i64::MIN for overflow and nonfinite inputs. For
// |x| >= 2^63 only the low mantissa word can affect the result, shifted
// left by exponent - 52. At 2^84 and above (including nonfinite) it is zero.
pub(super) fn truncate(a: &mut Asm, src: u8, rhs: bool) {
    let done = a.label();
    let zero = a.label();
    let target = u8::from(rhs);
    a.bytes(&[0xf2, 0x48, 0x0f, 0x2c, 0xc0 | target << 3 | src]);
    a.bytes(&[0x49, 0xba]);
    a.bytes(&i64::MIN.to_le_bytes());
    a.bytes(&[0x4c, 0x39, 0xd0 | target]);
    a.jcc(0x85, done);
    a.bytes(&[0x66, 0x48, 0x0f, 0x7e, 0xc2 | src << 3]); // movq rdx,xmm
    a.bytes(&[0x48, 0x89, 0xd1, 0x48, 0xc1, 0xe9, 52]); // rcx = sign and exponent
    a.bytes(&[0x81, 0xe1, 0xff, 7, 0, 0, 0x81, 0xe9]);
    a.bytes(&1075u32.to_le_bytes());
    a.bytes(&[0x83, 0xf9, 32]);
    a.jcc(0x83, zero);
    a.bytes(&[0x49, 0x89, 0xd2, 0x41, 0xf7, 0xda]); // neg r10d
    a.bytes(&[0x48, 0x85, 0xd2, 0x41, 0x0f, 0x48, 0xd2]); // cmovs edx,r10d
    a.bytes(&[0xd3, 0xe2, 0x89, 0xd0 | target]); // shl edx,cl; mov result,edx
    a.jmp(done);
    a.bind(zero);
    a.bytes(&[0x31, if rhs { 0xc9 } else { 0xc0 }]);
    a.bind(done);
}

fn load(a: &mut Asm, dst: u8, s: u16) {
    a.bytes(&[0xf2, 0x41, 0x0f, 0x10, 0x87 | dst << 3]);
    a.bytes(&(i32::from(s) * 16 + 8).to_le_bytes());
}
fn store(a: &mut Asm, src: u8, s: u16) {
    a.bytes(&[0xf2, 0x41, 0x0f, 0x11, 0x87 | src << 3]);
    a.bytes(&(i32::from(s) * 16 + 8).to_le_bytes());
}

fn view(shadow: usize, i: usize, word: usize) -> [u8; 4] {
    ((shadow + i * std::mem::size_of::<View>() + word * 8) as u32).to_le_bytes()
}

// Ordinary streams always have a non-null dense slot map. Typed
// streams and packed properties use a null map instead.
fn branch_dense(a: &mut Asm, shadow: usize, i: usize, dense: usize) {
    a.bytes(&[0x48, 0x83, 0xbc, 0x24]);
    a.bytes(&view(shadow, i, 1));
    a.bytes(&[0]);
    a.jcc(0x85, dense);
}

// Every integer view takes the low 8, 16 or 32 bits. The range
// guard excludes clamped, immutable and shared stores.
// Keep the source register intact for assignment expressions.
fn write_typed(a: &mut Asm, src: u8, shadow: usize, i: usize, done: usize) {
    use crate::value::TaKind;
    let single = a.label();
    let double = a.label();
    for (kind, label) in [(TaKind::F32, single), (TaKind::F64, double)] {
        a.bytes(&[0x83, 0xbc, 0x24]);
        a.bytes(&view(shadow, i, 2));
        a.bytes(&[kind as u8 + 1]);
        a.jcc(0x84, label);
    }
    truncate(a, src, false);
    a.bytes(&[0x48, 0x8b, 0x94, 0x24]);
    a.bytes(&view(shadow, i, 0));
    a.bytes(&[0x8b, 0x8c, 0x24]);
    a.bytes(&view(shadow, i, 2));
    let byte = a.label();
    let word = a.label();
    for (kind, label) in [
        (TaKind::U8, byte),
        (TaKind::I8, byte),
        (TaKind::U16, word),
        (TaKind::I16, word),
    ] {
        a.bytes(&[0x83, 0xf9, kind as u8 + 1]);
        a.jcc(0x84, label);
    }
    a.bytes(&[0x42, 0x89, 0x04, 0x8a]); // [rdx+r9*4] = eax
    a.jmp(done);
    a.bind(word);
    a.bytes(&[0x66, 0x42, 0x89, 0x04, 0x4a]);
    a.jmp(done);
    a.bind(byte);
    a.bytes(&[0x42, 0x88, 0x04, 0x0a]);
    a.jmp(done);
    a.bind(single);
    a.bytes(&[0x48, 0x8b, 0x94, 0x24]);
    a.bytes(&view(shadow, i, 0));
    // Save the unrounded assignment result while narrowing the store.
    a.bytes(&[0x66, 0x48, 0x0f, 0x7e, 0xc0 | src << 3]);
    a.bytes(&[0xf2, 0x0f, 0x5a, 0xc0 | src << 3 | src]);
    a.bytes(&[0xf3, 0x42, 0x0f, 0x11, 0x04 | src << 3, 0x8a]);
    a.bytes(&[0x66, 0x48, 0x0f, 0x6e, 0xc0 | src << 3]);
    a.jmp(done);
    a.bind(double);
    a.bytes(&[0x48, 0x8b, 0x94, 0x24]);
    a.bytes(&view(shadow, i, 0));
    a.bytes(&[0xf2, 0x42, 0x0f, 0x11, 0x04 | src << 3, 0xca]);
    a.jmp(done);
}

pub(super) fn canonicalize(a: &mut Asm, src: u8) {
    // Canonicalize NaNs on the packed heap boundary without
    // changing the assignment expression's original register.
    a.bytes(&[0x66, 0x48, 0x0f, 0x7e, 0xc2 | src << 3]); // movq rdx,xmm
    a.bytes(&[0x66, 0x0f, 0x2e, 0xc0 | src << 3 | src]);
    let ordered = a.label();
    a.jcc(0x8b, ordered);
    a.bytes(&[0x48, 0xba]);
    a.bytes(&crate::value::PACK_CANON_NAN.to_le_bytes());
    a.bind(ordered);
}

// rdx holds a canonical packed number. Publish to both mirrors before
// advancing the stream. No guards or helper calls between these stores.
fn write(a: &mut Asm, layout: &JitLayout, shadow: usize, i: usize) {
    a.bytes(&[0x48, 0x8b, 0x84, 0x24]);
    a.bytes(&view(shadow, i, 0));
    a.bytes(&[0x4a, 0x89, 0x14, 0xc8]); // mirror[r9]=rdx
    a.bytes(&[0x48, 0x8b, 0x84, 0x24]);
    a.bytes(&view(shadow, i, 1));
    a.bytes(&[0x42, 0x8b, 0x04, 0x88]); // eax=slots[r9]
    a.bytes(&[0x48, 0x69, 0xc0]);
    a.bytes(&(layout.entry_size as u32).to_le_bytes());
    a.bytes(&[0x48, 0x03, 0x84, 0x24]);
    a.bytes(&view(shadow, i, 2));
    a.bytes(&[0x48, 0x89, 0x90]);
    a.bytes(&(layout.entry_value as u32).to_le_bytes());
}

fn setup(a: &mut Asm, guard: &Guards, size: u32, miss: usize) {
    a.bytes(&[0x48, 0x81, 0xec]);
    a.bytes(&size.to_le_bytes());
    a.bytes(&[0x4c, 0x89, 0xe7, 0x48, 0x89, 0xe2, 0x48, 0xbe]); // ctx, guards, rsp
    a.bytes(&(guard as *const Guards as usize).to_le_bytes());
    a.bytes(&[0x48, 0xb8]);
    a.bytes(&(prepare as *const () as usize).to_le_bytes());
    a.bytes(&[0xff, 0xd0, 0x48, 0x85, 0xc0]);
    a.jcc(0x84, miss);
    a.bytes(&[0x49, 0x89, 0xc0]); // r8=count
}

pub(super) fn emit(
    a: &mut Asm,
    source: &Source<'_>,
    layout: &JitLayout,
    pcs: &[usize],
    head: usize,
    jump: usize,
    pins: &mut Pins,
) -> bool {
    if head >= jump
        || jump + 1 >= pcs.len()
        || !layout.valid
        || layout.entry_accessor != layout.entry_value + 8
    {
        return false;
    }
    if rect::emit(a, source, pcs, head, jump, pins) {
        return true;
    }
    if let Some(nest) = jam::Nest::plan(source, head, jump) {
        nest.emit(a, layout, pcs[head], pins);
        return true;
    }
    if nested::emit(a, source, pcs, head, jump, pins) {
        return true;
    }
    if dense::emit(a, source, pcs, head, jump, pins) {
        return true;
    }
    let Some(Plan { guards, code, peak }) = Plan::build_with_stride(source, head, jump, true)
    else {
        if fill::emit(a, source, pcs, head, jump, pins) {
            return true;
        }
        return indexed::emit(a, source, layout, pcs, head, jump, pins);
    };
    let shadow = 0;
    let size =
        (shadow + std::mem::size_of::<View>() * guards.streams.len()).next_multiple_of(16) as u32;
    let mut guards = guards;
    guards.contiguous = contiguous::Kernel::plan(&guards, &code).map(Box::new);
    let pin = Box::new(Guards::Affine(guards));
    let Guards::Affine(guard) = &*pin else {
        unreachable!()
    };
    let miss = a.label();
    let repeat = a.label();
    let dense_only = countdown::emit(a, guard, layout, size, shadow, miss);
    if !dense_only {
        setup(a, &pin, size, miss);
    }
    let scaled = guard.scaled();
    let dense_only = dense_only || scaled;
    let cached = a.label();
    if guard.memo.is_some() || guard.contiguous.is_some() {
        // A trip count is at most 2^32. MAX indicates a complete hit.
        a.bytes(&[0x49, 0x83, 0xf8, 0xff]); // cmp r8,-1
        a.jcc(0x84, cached);
    }
    if guard.reverse {
        a.bytes(&[0x4d, 0x89, 0xc1])
    } else {
        a.bytes(&[0x45, 0x31, 0xc9]);
    } // r9=iteration

    let finished = a.label();
    if !guard.reverse
        && !scaled
        && guard
            .streams
            .iter()
            .all(|s| guard.stride(s.index.slot) == 1)
    {
        integer::emit(a, guard, &code, peak, shadow, layout, finished, dense_only);
    }
    // Keep frequently used locals in the volatile XMM registers above the expression stack.
    let regs = 8;
    let homes = &guard.scalars[..guard.scalars.len().min((regs - peak) as usize)];
    let home = |slot| {
        homes
            .iter()
            .position(|&s| s == slot)
            .map(|i| peak + i as u8)
    };
    for &s in homes {
        if !guard.scratch.contains(&s) {
            load(a, home(s).unwrap(), s);
        }
    }
    // Convert scaled read-only streams to pointer recurrences. On SysV
    // the arithmetic templates leave these caller-saved GPRs free. The
    // bitwise templates need scratch registers and can exit the integer
    // path partway through the loop, so keep their original addressing.
    let mut cursors = Vec::new();
    if scaled
        && guard
            .streams
            .iter()
            .all(|s| guard.stride(s.index.slot) == 1)
        && !guard.reverse
        && guard
            .streams
            .iter()
            .filter(|s| s.index.scale.is_some())
            .count()
            <= 3
        && !code
            .iter()
            .any(|op| matches!(op, Inst::Bitwise(..) | Inst::Write(..)))
    {
        let mut regs = [7u8, 6, 1, 2, 10, 11].into_iter();
        for (i, stream) in guard.streams.iter().enumerate() {
            if stream.index.scale.is_none() {
                continue;
            }
            let (Some(base), Some(stride)) = (regs.next(), regs.next()) else {
                break;
            };
            for (word, reg) in [base, stride].into_iter().enumerate() {
                a.bytes(&[0x48 | (reg >> 3) << 2, 0x8b, 0x84 | (reg & 7) << 3, 0x24]);
                a.bytes(&view(shadow, i, word));
            }
            a.bytes(&[0x48 | (stride >> 3), 0xc1, 0xe0 | (stride & 7), 3]); // elements to bytes
            cursors.push((i, base, stride));
        }
    }
    a.bind(repeat);
    if guard.reverse {
        a.bytes(&[0x49, 0xff, 0xc9]);
    }
    for inst in &code {
        let stride = match *inst {
            Inst::Read(_, i) | Inst::Write(_, i) => guard.stride(guard.streams[i].index.slot),
            _ => 1,
        };
        if stride != 1 {
            // The leaf read/write sequences use rax, rcx, rdx and r10.
            // Keep the original iteration in r11 and scale only the index.
            a.bytes(&[0x4d, 0x89, 0xcb, 0x4d, 0x6b, 0xc9, stride as u8]);
        }
        match *inst {
            Inst::Constant(dst, bits) => super::numeric_loop::constant(a, dst, bits),
            Inst::Load(dst, s) => {
                if let Some(src) = home(s) {
                    a.bytes(&[0x66, 0x0f, 0x28, 0xc0 | dst << 3 | src]);
                } else {
                    load(a, dst, s);
                }
            }
            Inst::Save(src, s) => {
                if let Some(dst) = home(s) {
                    a.bytes(&[0x66, 0x0f, 0x28, 0xc0 | dst << 3 | src]);
                } else {
                    store(a, src, s);
                }
            }
            Inst::Bitwise(dst, op, immediate) => {
                truncate(a, dst, false);
                if let Some(n) = immediate {
                    a.bytes(&[0xb9]);
                    a.bytes(&n.to_le_bytes());
                } else {
                    truncate(a, dst + 1, true);
                }
                a.bitop_result(&op, dst);
            }
            Inst::Binary(dst, op) => a.bytes(&[0xf2, 0x0f, op, 0xc0 | dst << 3 | (dst + 1)]),
            Inst::Read(dst, i) => {
                if let Some(&(_, base, _)) = cursors.iter().find(|c| c.0 == i) {
                    a.bytes(&[
                        0xf2,
                        0x40 | (base >> 3),
                        0x0f,
                        0x10,
                        (dst << 3) | (base & 7),
                    ]);
                    continue;
                }
                a.bytes(&[0x48, 0x8b, 0x84, 0x24]);
                a.bytes(&view(shadow, i, 0));
                if guard.streams[i].index.scale.is_some() {
                    a.bytes(&[0x4c, 0x89, 0xca, 0x48, 0x0f, 0xaf, 0x94, 0x24]); // rdx=r9*stride
                    a.bytes(&view(shadow, i, 1));
                    a.bytes(&[0xf2, 0x0f, 0x10, 0x04 | dst << 3, 0xd0]);
                } else {
                    let done = a.label();
                    if !dense_only {
                        let dense = a.label();
                        branch_dense(a, shadow, i, dense);
                        a.bytes(&[0x48, 0x89, 0xc2, 0x4c, 0x89, 0xc8]); // rdx = data, rax = iteration
                        a.bytes(&[0x8b, 0x8c, 0x24]);
                        a.bytes(&view(shadow, i, 2));
                        if !guard.streams[i].write && guard.probe_once() {
                            let typed = a.label();
                            a.bytes(&[0x85, 0xc9]); // zero marker selects packed properties
                            a.jcc(0x85, typed);
                            a.bytes(&[0x48, 0x69, 0xc0]);
                            a.bytes(&(layout.property_size as u32).to_le_bytes());
                            a.bytes(&[0xf2, 0x0f, 0x10, 0x84 | dst << 3, 0x02]);
                            a.bytes(&(layout.property_value as i32).to_le_bytes());
                            a.jmp(done);
                            a.bind(typed);
                        }
                        a.bytes(&[0xff, 0xc9]); // ecx = kind
                        super::typed::load_kind(a, dst, None);
                        a.jmp(done);
                        a.bind(dense);
                    }
                    a.bytes(&[0xf2, 0x42, 0x0f, 0x10, 0x04 | dst << 3, 0xc8]); // mirror[r9]
                    a.bind(done);
                }
            }
            Inst::Write(src, i) => {
                canonicalize(a, src);
                let done = a.label();
                if !dense_only {
                    let dense = a.label();
                    let packed = a.label();
                    branch_dense(a, shadow, i, dense);
                    if !guard.streams[i].read {
                        a.bytes(&[0x83, 0xbc, 0x24]);
                        a.bytes(&view(shadow, i, 2));
                        a.bytes(&[0]);
                        a.jcc(0x84, packed);
                    }
                    write_typed(a, src, shadow, i, done);
                    a.bind(packed);
                    a.bytes(&[0x49, 0x69, 0xc1]); // rax = r9 * sizeof(Property)
                    a.bytes(&(layout.property_size as u32).to_le_bytes());
                    a.bytes(&[0x48, 0x03, 0x84, 0x24]);
                    a.bytes(&view(shadow, i, 0));
                    a.mem(&[0x48, 0x89], 0x90, layout.property_value as i32);
                    a.jmp(done);
                    a.bind(dense);
                }
                write(a, layout, shadow, i);
                a.bind(done);
            }
        }
        if stride != 1 {
            a.bytes(&[0x4d, 0x89, 0xd9]); // r9 = iteration
        }
    }
    if let Some(reg) = home(guard.counter) {
        super::numeric_loop::constant(a, 0, 1.0f64.to_bits());
        a.bytes(&[0xf2, 0x0f, 0x58, 0xc0 | reg << 3]);
    }
    for (_, base, stride) in cursors {
        a.bytes(&[
            0x48 | ((stride >> 3) << 2) | (base >> 3),
            0x01,
            0xc0 | ((stride & 7) << 3) | (base & 7),
        ]);
    }
    if guard.reverse {
        a.bytes(&[0x4d, 0x85, 0xc9]);
        a.jcc(0x85, repeat)
    } else {
        a.bytes(&[0x49, 0xff, 0xc1, 0x4d, 0x39, 0xc1]);
        a.jcc(0x82, repeat);
    }
    for &s in homes {
        if code
            .iter()
            .any(|inst| matches!(inst, Inst::Save(_, slot) if *slot == s))
        {
            store(a, home(s).unwrap(), s);
        }
    }
    a.bind(finished);
    // Add one trip count for every increment in the body. Even with
    // 96 increments, uint32 inputs keep every result exactly representable.
    a.bytes(&[0xf2, 0x49, 0x0f, 0x2a, 0xc8]); // cvtsi2sd xmm1,r8
    for &s in &guard.increments {
        load(a, 0, s);
        a.bytes(&[0xf2, 0x0f, 0x58, 0xc1]);
        store(a, 0, s);
    }
    if matches!(guard.bound, Bound::Countdown) {
        // The last failed --n >= 0 also decrements the counter.
        super::numeric_loop::constant(a, 0, (-1.0f64).to_bits());
        store(a, 0, guard.counter);
    }
    {
        if let Some(memo) = &guard.memo {
            memo.emit_record(a, guard);
        }
        a.bind(cached);
    }
    pins.push(pin);
    a.bytes(&[0x48, 0x81, 0xc4]);
    a.bytes(&size.to_le_bytes());
    a.jmp(pcs[jump + 1]);
    a.bind(miss);
    a.bytes(&[0x48, 0x81, 0xc4]);
    a.bytes(&size.to_le_bytes());
    true
}

#[cfg(test)]
thread_local! {
    static TRIPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[test]
fn enters_native_loop() {
    use crate::{bytecode::Tier, Completion, Engine};
    let mut engine = Engine::new();
    engine.set_tier(Tier::Jit);
    engine.set_tier_threshold(0);
    TRIPS.set(0);
    let result = engine
        .eval(
            r#"
        function dot(a,b,n) {
            let s=0;
            for (let i=0;i<n;i++) s+=a[i]*b[i];
            return s;
        }
        let a=[];
        for(let i=0;i<256;i++) a.push(i);
        dot(a,a,256);
    "#,
            false,
        )
        .unwrap();
    assert!(matches!(result, Completion::Value(_)));
    assert!(TRIPS.get() >= 250);
}

#[test]
fn countdown_enters_at_header_with_uninitialized_scratch() {
    use crate::{bytecode::Tier, Engine};
    let mut engine = Engine::new();
    engine.set_tier(Tier::Jit);
    engine.set_tier_threshold(0);
    engine
        .eval("var a=[]; for(var k=0;k<64;k++) a.push(k);", false)
        .unwrap();
    TRIPS.set(0);
    engine
        .eval(
            r#"
        function mask(a,n) {
            var i=0,j=0,x;
            while (--n>=0) {
                x=a[i++]|0;
                a[j++]=(x<<1)&31;
            }
        }
        mask(a,64);
    "#,
            false,
        )
        .unwrap();
    assert_eq!(TRIPS.get(), 64);
}

#[test]
fn affine_reverse_and_dynamic_offsets() {
    use crate::{bytecode::Tier, Engine};
    let mut engine = Engine::new();
    engine.set_tier(Tier::Jit);
    engine.set_tier_threshold(0);
    engine
        .eval(
            r#"
     function backwards(a,n,offset){
        while(--n>=0)a[n]=a[n+offset]+1;
        return n;
     }
     function shift(a,b,start,limit){
        var i=start;
        while(i<limit.end){
            b[i-start]=a[i]*2;
            ++i;
        }
        return i;
     }
     var a=[0,0,0,0,1];
 "#,
            false,
        )
        .unwrap();
    TRIPS.set(0);
    engine
        .eval(
            r#"
    if(backwards(a,4,1)!==-1||a.join()!=='5,4,3,2,1')throw 1;
    if(shift(a,a,1,{end:5})!==5||a.join()!=='8,6,4,2,1')throw 2;
 "#,
            false,
        )
        .unwrap();
    assert_eq!(TRIPS.get(), 8);
    engine
        .eval(
            r#"
    var calls=0;
    shift(a,a,3,{get end(){calls++;return 5}});
    if(calls!==3)throw 3;
 "#,
            false,
        )
        .unwrap();
}

#[test]
fn scaled_fields_check_ranges_and_refresh_owners() {
    use crate::{bytecode::Tier, Engine};
    let mut e = Engine::new();
    e.set_tier(Tier::Jit);
    e.set_tier_threshold(0);
    e.eval(
        r#"
        function gather(o,a,k) {
            var t=0;
            for(var j=0;j<a.length;j++) t+=o.data[j*k]*a[j];
            return t;
        }
        var a=[],b=[],o={data:b};
        for(var i=0;i<64;i++){a.push(1); b.push(i,i);}
    "#,
        false,
    )
    .unwrap();
    TRIPS.set(0);
    e.eval(
        r#"
        if(gather(o,a,2)!==2016 || gather(o,a,0)!==0)throw 1;
    "#,
        false,
    )
    .unwrap();
    assert!(TRIPS.get() >= 128);
    e.eval(
        r#"
        o.data=a;
        if(gather(o,a,1)!==64 || !Number.isNaN(gather(o,a,2)))throw 2;
        var count=0;
        if(gather({get data(){count++;return a}},a,1)!==64||count!==64)throw 3;
        count=0;
        if(gather(o,a,{valueOf(){count++;return 1}})!==64||count!==64)throw 4;
        if(!Number.isNaN(gather(o,a,.5))||!Number.isNaN(gather(o,a,4294967295))) throw 5;
        delete a[16];
        if(!Number.isNaN(gather(o,a,1)))throw 6;
        Object.defineProperty(a,"16",{get(){throw 42}});
        try{gather(o,a,1);throw 7}catch(x){if(x!==42)throw x}
    "#,
        false,
    )
    .unwrap();
}

#[test]
fn distinct_strides_share_no_cursor_state() {
    use crate::{bytecode::Tier, Engine};
    let mut e = Engine::new();
    e.set_tier(Tier::Jit);
    e.set_tier_threshold(0);
    e.eval(
        r#"
        function three(a,b,c,x,y,z,n) {
            var sum=0;
            for(var j=0;j<n;j++)
                sum+=a[x*j]+b[y*j]+c[z*j]+a[x*j];
            return sum;
        }
        function four(a,x,y,z,w,n) {
            var sum=0;
            for(var j=0;j<n;j++)
                sum+=a[x*j]+a[y*j]+a[z*j]+a[w*j];
            return sum;
        }
        var a=[];for(var i=0;i<256;i++)a.push(i);
    "#,
        false,
    )
    .unwrap();
    TRIPS.set(0);
    e.eval(
        r#"
        if(three(a,a,a,2,1,3,64)!==2016*8)throw 1;
        if(four(a,2,1,3,4,64)!==2016*10)throw 2;
    "#,
        false,
    )
    .unwrap();
    assert!(TRIPS.get() >= 128);
}

#[test]
fn typed_input_and_fresh_destination_enter_native_loop() {
    use crate::{bytecode::Tier, Completion, Engine};
    let mut engine = Engine::new();
    engine.set_tier(Tier::Jit);
    engine.set_tier_threshold(0);
    TRIPS.set(0);
    let result = engine
        .eval(
            r#"
        function transform(a) {
            let b=[];
            for(let i=0;i<a.length;++i) b[i]=(a[i]^37)+3;
            return b;
        }
        let input=new Uint16Array(800);
        input[799]=66;
        let out=transform(input);
        out.length + "," + out[0] + "," + out[799]
    "#,
            false,
        )
        .unwrap();
    assert!(matches!(result, Completion::Value(s) if s == "800,40,106"));
    assert!(TRIPS.get() >= 800);
}

#[test]
fn packed_inputs_and_narrowing_stores_run_in_source_order() {
    use crate::{bytecode::Tier, Completion, Engine};
    let mut engine = Engine::new();
    engine.set_tier(Tier::Jit);
    engine.set_tier_threshold(0);
    TRIPS.set(0);
    let result = engine
        .eval(
            r#"
        function fill(a,b,n) {
            for(let j=0;j<n;j++) a[j]=b[j]=16777217;
        }
        function convert(src) {
            let out=[];
            for(let j=0;j<src.length;j++)out[j]=src[j]-16777216;
            return out;
        }
        function sum(a) {
            let s=0;
            for(let j=0;j<a.length;j++)s+=a[j];
            return s;
        }
        let x=new Float64Array(1024),y=new Float32Array(1024);
        fill(x,y,1024);
        let data=convert(x);
        if(y[333]!==16777216 || sum(data)!==1024) throw 1;
        let reads=0;
        Object.defineProperty(data,1022,{get(){reads++; data[1023]=91;return 4;}});
        if(sum(data)!==1117 || reads!==1) throw 2;
        "passed"
    "#,
            false,
        )
        .unwrap();
    assert!(matches!(result,Completion::Value(s) if s=="passed"));
    assert!(TRIPS.get() >= 3072, "{} native iterations", TRIPS.get());
}

#[test]
fn strided_streams_run_complete_bodies() {
    use crate::{bytecode::Tier, Completion, Engine};
    let mut engine = Engine::new();
    engine.set_tier(Tier::Jit);
    engine.set_tier_threshold(0);
    TRIPS.set(0);
    let result = engine
        .eval(
            r#"
        function convert(a,b,n) {
            var i=0,j=0;
            while (i<n) {
                b[i++]=a[j]+1;
                b[i++]=a[j++]+2;
                i++;
            }
            return [i,j,b[i-3],b[i-2],b[i-1]].join(",");
        }
        var a=new Uint8Array(200),b=new Int16Array(600);
        a[199]=17;
        convert(a,b,598);
    "#,
            false,
        )
        .unwrap();
    assert!(matches!(result, Completion::Value(ref v) if v=="600,200,18,19,0"));
    assert_eq!(TRIPS.get(), 200);
}

#[test]
fn scaled_reads_account_for_every_induction_step() {
    use crate::{bytecode::Tier, Engine};
    let mut e = Engine::new();
    e.set_tier(Tier::Jit);
    e.set_tier_threshold(0);
    e.eval(
        r#"
        function gather(o,k,n) {
            var i=0,t=0;
            while(i<n) {
                t+=o.data[i*k];
                i++;
                i++;
            }
            return t;
        }
        var a=[];
        for(var j=0;j<256;j++) a.push(j);
        "#,
        false,
    )
    .unwrap();
    TRIPS.set(0);
    e.eval("if(gather({data:a},2,127)!==8064)throw 1;", false)
        .unwrap();
    assert!(TRIPS.get() >= 64);
    e.eval(
        r#"
        if(!Number.isNaN(gather({data:a},2,129)))throw 2;
        if(gather({data:new Uint16Array(a)},2,127)!==8064)throw 3;
        if(gather({data:[1,2,3,4,5]},2,3)!==6)throw 4;
        "#,
        false,
    )
    .unwrap();
}

#[test]
fn named_streams_recheck_bounds_storage_and_counter_values() {
    use crate::{bytecode::Tier, Completion, Engine};
    let mut engine = Engine::new();
    engine.set_tier(Tier::Jit);
    engine.set_tier_threshold(0);
    TRIPS.set(0);
    let result = engine
        .eval(
            r#"
        let count = 16, stride = 4, a = new Float32Array(64);
        function fill(i) {
            for (; i < count * stride; i++) a[i] = i * 0.5;
            return i;
        }
        function sum() {
            let s = 0;
            for (let i = 0; i < count * stride; i++) s += a[i];
            return s;
        }
        function local() {
            const b = a;
            let s = 0;
            for (let i = 0; i < count * stride; i++) s += b[i];
            return s;
        }
        for (let j = 0; j < 10; j++) {
            if (fill(-0) !== 64 || !Object.is(a[0], -0) || sum() !== 1008 || local() !== 1008)
                throw "typed";
        }
        a = new Array(64).fill(2);
        if (sum() !== 128 || local() !== 128) throw "dense";
        stride = 2;
        if (fill(4) !== 32 || a[3] !== 2 || a[31] !== 15.5 || a[32] !== 2) throw "range";
        let seen = 0;
        Object.defineProperty(a, 5, {get(){ seen++; count = 3; return 9; }});
        if (sum() !== 19 || seen !== 1) throw "accessor";
        a = new Float32Array(4);
        if (!Number.isNaN(sum())) throw "bounds";
        count = {valueOf(){ seen++; return 1.25; }};
        if (fill(0) !== 3 || seen !== 5) throw "coercion";
        true
    "#,
            false,
        )
        .unwrap();
    match result {
        Completion::Value(v) => assert_eq!(v, "true"),
        Completion::Throw { name, message } => panic!("{name}: {message}"),
    }
    assert!(
        TRIPS.get() >= 3 * 8 * 64,
        "{} native iterations",
        TRIPS.get()
    );
}
