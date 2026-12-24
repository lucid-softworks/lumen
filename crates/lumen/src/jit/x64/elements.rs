//! Shared dense read for local and stack receivers. The leaf accepts an
//! object in r10 and either a double in xmm0 or a checked index in rax.
//! It replaces operands only after checking bounds, holes and descriptors.
//! Without an integer entry it returns the borrowed packed word in rdx.
use super::{prop_probe_offsets, Asm};
use crate::value::JitLayout;

pub(super) enum Key {
    Stack { method: bool },
    // Byte offset of the first operand consumed by the fused key.
    Integer(i8),
}

pub(super) fn read(
    a: &mut Asm,
    stub: usize,
    slot: Option<u16>,
    key: Key,
    strong: i32,
    slow: usize,
    done: usize,
) {
    let (offset, method) = match key {
        Key::Stack { method } => {
            a.cmp_byte_r13(-16, 4);
            a.jcc(0x85, slow);
            a.bytes(&[0xf2, 0x41, 0x0f, 0x10, 0x45, 0xf8]);
            (-16, method)
        }
        Key::Integer(offset) => (offset, false),
    };
    if let Some(s) = slot {
        let off = i32::from(s) * 16;
        a.mem(&[0x41, 0x80], 0xbf, off);
        a.bytes(&[8]);
        a.jcc(0x85, slow);
        a.bytes(&[0x4d, 0x8b, 0x97]);
        a.bytes(&(off + 8).to_le_bytes());
    } else {
        a.cmp_byte_r13(i32::from(offset) - 16, 8);
        a.jcc(0x85, slow);
        a.mem(&[0x4d, 0x8b], 0x95, i32::from(offset) - 8);
    }
    // A computed method call keeps the receiver below the cloned callee.
    // Only an ordinary stack read consumes an owner on a successful probe.
    let consume = slot.is_none() && !method;
    if consume {
        a.bytes(&[0x49, 0x83, 0xba]);
        a.bytes(&strong.to_le_bytes());
        a.bytes(&[1]);
        a.jcc(0x86, slow);
    }
    let width = if consume { 16 - offset } else { -offset };
    a.add_sp(-width);
    a.bytes(&[0xe8]);
    a.rel32(stub);
    let miss = a.label();
    a.bytes(&[0x85, 0xc0]);
    a.jcc(0x84, miss);
    if consume {
        a.bytes(&[0x49, 0xff, 0x8a]);
        a.bytes(&strong.to_le_bytes());
    }
    a.jmp(done);
    a.bind(miss);
    a.add_sp(width);
}

pub(super) fn emit(a: &mut Asm, stub: usize, layout: &JitLayout, integer: Option<usize>) {
    a.bind(stub);
    let [body, exotic, plain, _, _, entries, len, size, _, value, strong] =
        prop_probe_offsets(layout).unwrap();
    let miss = a.label();
    let typed = a.label();
    let classic = a.label();
    let inline = a.label();
    let packed = a.label();
    let load = a.label();
    let offset = |a: &mut Asm, off: usize| a.bytes(&(off as i32).to_le_bytes());
    // Unsigned bounds also reject NaN, infinities and cvttsd2si overflow.
    a.bytes(&[
        0xf2, 0x48, 0x0f, 0x2c, 0xc0, 0xb9, 0xfe, 0xff, 0xff, 0xff, 0x48, 0x39, 0xc8,
    ]);
    a.jcc(0x87, miss);
    a.bytes(&[0xf2, 0x48, 0x0f, 0x2a, 0xc8, 0x66, 0x0f, 0x2e, 0xc1]);
    a.jcc(0x85, miss);
    if let Some(integer) = integer {
        a.bind(integer);
    }
    a.bytes(&[0x4d, 0x8d, 0x9a]);
    a.bytes(&body.to_le_bytes());
    a.bytes(&[0x41, 0x80, 0xbb]);
    a.bytes(&plain.to_le_bytes());
    a.bytes(&[0]);
    a.jcc(0x84, typed);
    a.bytes(&[0x41, 0x0f, 0xb6, 0x8b]);
    a.bytes(&exotic.to_le_bytes());
    let ordinary = a.label();
    a.bytes(&[0x83, 0xf9, layout.exotic_none_tag]);
    a.jcc(0x84, ordinary);
    a.bytes(&[0x83, 0xf9, layout.exotic_array_tag]);
    a.jcc(0x85, miss);
    a.bind(ordinary);
    a.bytes(&[0x49, 0x8b, 0x93]);
    offset(a, layout.obj_props + layout.props_elems);
    a.bytes(&[0x48, 0x85, 0xd2]);
    a.jcc(0x84, miss);
    a.bytes(&[0x48, 0x8b, 0x8a]);
    offset(a, layout.dense_packed);
    a.bytes(&[0x48, 0x85, 0xc9]);
    a.jcc(0x84, inline);
    a.bytes(&[0x48, 0x3b, 0x81]);
    offset(a, layout.vec_len_off);
    a.jcc(0x83, miss);
    a.bytes(&[0x48, 0x8b, 0x89]);
    offset(a, layout.vec_ptr_off);
    a.jmp(packed);
    a.bind(inline);
    a.bytes(&[0x0f, 0xb6, 0x8a]);
    offset(a, layout.dense_inline_len);
    a.bytes(&[0x85, 0xc9]);
    a.jcc(0x84, classic);
    a.bytes(&[0x48, 0x39, 0xc8]);
    a.jcc(0x83, miss);
    a.bytes(&[0x48, 0x8d, 0x8a]);
    offset(a, layout.dense_inline_slots);
    a.bind(packed);
    a.bytes(&[0x48, 0x69, 0xc0]);
    offset(a, layout.property_size);
    a.bytes(&[0x48, 0x01, 0xc8]);
    a.jmp(load);
    a.bind(classic);
    a.bytes(&[0x48, 0x3b, 0x82]);
    offset(a, layout.dense_elems + layout.vec_len_off);
    a.jcc(0x83, miss);
    a.bytes(&[0x48, 0x8b, 0x8a]);
    offset(a, layout.dense_elems + layout.vec_ptr_off);
    a.bytes(&[0x8b, 0x04, 0x81, 0x49, 0x3b, 0x83]);
    a.bytes(&len.to_le_bytes());
    a.jcc(0x83, miss);
    a.bytes(&[0x48, 0x69, 0xc0]);
    a.bytes(&size.to_le_bytes());
    a.add_entries(layout, entries);
    a.bytes(&[0x48, 0x05]);
    a.bytes(&(value - layout.property_value as i32).to_le_bytes());
    a.bind(load);
    // Holes must perform prototype lookup. r10 stays live through decoding.
    a.bytes(&[0x66, 0x81, 0xb8]);
    offset(a, layout.property_value + 6);
    a.bytes(&((crate::value::PACK_EMPTY >> 48) as u16).to_le_bytes());
    a.jcc(0x84, miss);
    super::load_packed(
        a,
        layout.property_meta as i32,
        layout.property_value as i32,
        miss,
    );
    if integer.is_some() {
        super::clone_packed(a, strong);
    }
    a.bytes(&[0xb8, 1, 0, 0, 0, 0xc3]);
    a.bind(typed);
    // Typed reads push a wide value. The borrowed caller needs a packed
    // word in rdx, so let its ordinary bytecode handle typed arrays.
    if integer.is_some() {
        super::typed::read(a, layout, miss);
    }
    a.bind(miss);
    a.bytes(&[0x31, 0xc0, 0xc3]);
}

// An in-bounds index of an ASCII string is an immutable own property, so the
// read needs no prototype guard. The operands stay in place on a miss.
pub(super) fn read_string(a: &mut Asm, stub: usize, slot: Option<u16>, slow: usize, done: usize) {
    a.cmp_byte_r13(-16, 4);
    a.jcc(0x85, slow);
    if let Some(s) = slot {
        let off = i32::from(s) * 16;
        a.mem(&[0x41, 0x80], 0xbf, off); // cmp byte [r15 + off], string
        a.bytes(&[6]);
        a.jcc(0x85, slow);
        a.mem(&[0x4d, 0x8b], 0x8f, off + 8); // r9 = string
    } else {
        a.cmp_byte_r13(-32, 6);
        a.jcc(0x85, slow);
        a.mem(&[0x4d, 0x8b], 0x8d, -24); // r9 = string
        a.bytes(&[0x49, 0x83, 0x39, 1]); // the helper frees a last owner
        a.jcc(0x86, slow);
    }
    a.bytes(&[0xe8]);
    a.rel32(stub);
    a.bytes(&[0x48, 0x85, 0xc0]);
    a.jcc(0x84, slow);
    if slot.is_none() {
        a.bytes(&[0x49, 0xff, 0x09]); // dec receiver strong count
        a.add_sp(-16);
    }
    a.bytes(&[0x48, 0xff, 0x00]); // inc unit strong count
    a.bytes(&[0x49, 0xc7, 0x45, 0xf0, 6, 0, 0, 0]); // String
    a.bytes(&[0x49, 0x89, 0x45, 0xf8]);
    a.jmp(done);
}

/// Return the pinned one-unit string for r9[key] in rax, or zero on a miss.
pub(super) fn string_stub(a: &mut Asm, stub: usize, latin1_units: i32) {
    use crate::lstr::{ASCII_HINT, CAP_OFF, DATA_OFF, LEN_OFF};
    let miss = a.label();
    a.bind(stub);
    a.mem(&[0x41, 0xf7], 0x81, CAP_OFF as i32);
    a.bytes(&ASCII_HINT.to_le_bytes());
    a.jcc(0x84, miss);
    a.bytes(&[0xf2, 0x41, 0x0f, 0x10, 0x45, 0xf8]); // xmm0 = key
    a.bytes(&[0xf2, 0x48, 0x0f, 0x2c, 0xc8]); // rcx = truncated key
    a.bytes(&[0xf2, 0x48, 0x0f, 0x2a, 0xc9]); // xmm1 = rcx
    a.bytes(&[0x66, 0x0f, 0x2e, 0xc1]);
    a.jcc(0x85, miss);
    // Unsigned bounds also reject negatives, NaN and conversion overflow.
    a.mem(&[0x41, 0x8b], 0x81, LEN_OFF as i32);
    a.bytes(&[0x48, 0x39, 0xc1]);
    a.jcc(0x83, miss);
    a.bytes(&[0x41, 0x0f, 0xb6, 0x8c, 0x09]); // ecx = byte [r9 + rcx + data]
    a.bytes(&(DATA_OFF as i32).to_le_bytes());
    a.bytes(&[0x4d, 0x8b, 0x5c, 0x24, 0x48]); // r11 = interp
    a.mem(&[0x49, 0x8b], 0x83, latin1_units); // rax = table
    a.bytes(&[0x48, 0x8b, 0x04, 0xc8, 0xc3]); // rax = [rax + rcx*8]; ret
    a.bind(miss);
    a.bytes(&[0x31, 0xc0, 0xc3]);
}

// Consume an object-valued data property and a pure index without
// materializing either operand. The original owner keeps the receiver
// rooted through the non-calling dense/typed probe. A computed method
// acquires its receiver only once lookup has succeeded.
pub(super) fn borrowed(
    a: &mut Asm,
    source: &super::Source<'_>,
    layout: &JitLayout,
    pcs: &[usize],
    pc: usize,
    stub: &mut Option<usize>,
    retry: usize,
) -> bool {
    use super::{Op, PropRecv};
    let [Op::GetPropThis(..) | Op::GetPropLocal(..), index, op @ (Op::GetElem | Op::GetMethodElem), _, ..] =
        &source.jit_ops()[pc..]
    else {
        return false;
    };
    let Some([.., strong]) = prop_probe_offsets(layout) else {
        return false;
    };
    match *index {
        Op::LoadLocal(s) => {
            let off = i32::from(s) * 16;
            a.mem(&[0x41, 0x80], 0xbf, off);
            a.bytes(&[4]);
            a.jcc(0x85, retry);
            a.mem(&[0xf2, 0x41, 0x0f, 0x10], 0x87, off + 8);
            super::predicates::unpack_object(a, retry);
        }
        Op::Const(k) => {
            let Some(bits) = source.jit_const_num(k) else {
                return false;
            };
            super::numeric_loop::constant(a, 0, bits);
            super::predicates::unpack_object(a, retry);
        }
        Op::GetPropThis(..) | Op::GetPropLocal(..) => {
            let site = source.site(pc + 1);
            if site.preferred.is_none() && site.own_pair.is_none() {
                return false;
            }
            let recv = match *index {
                Op::GetPropLocal(s, ..) => PropRecv::Slot(s),
                _ => PropRecv::This,
            };
            super::predicates::unpack_object(a, retry);
            a.bytes(&[0x66, 0x49, 0x0f, 0x6e, 0xda]); // xmm3 = borrowed receiver
            if !super::emit_site_word(a, layout, site, Some(recv), retry) {
                a.jmp(retry);
                return true;
            }
            a.bytes(&[0x66, 0x48, 0x0f, 0x6e, 0xc2]); // xmm0 = packed key
                                                      // Packed tags and numeric NaNs both fail the index check.
            a.bytes(&[0x66, 0x49, 0x0f, 0x7e, 0xda]);
        }
        _ => return false,
    }
    let method = matches!(op, Op::GetMethodElem);
    if method {
        a.add_sp(16);
    }
    let entry = *stub.get_or_insert_with(|| a.label());
    a.bytes(&[0xe8]);
    a.rel32(entry);
    a.bytes(&[0x85, 0xc0]);
    if method {
        let hit = a.label();
        a.jcc(0x85, hit);
        a.add_sp(-16);
        a.jmp(retry);
        a.bind(hit);
        a.bytes(&[0x4c, 0x89, 0xd2, 0xb8, 8, 0, 0, 0]);
        a.inc_strong_rdx(strong);
        a.store_pair_r13(-32);
    } else {
        a.jcc(0x84, retry);
    }
    a.jmp(pcs[pc + 3]);
    true
}

#[cfg(test)]
mod tests {
    use crate::{bytecode::Tier, Completion, Engine};

    #[test]
    fn indexed_method_retains_receiver_before_evaluating_arguments() {
        let source = r#"
            function f(v){return this.x+v;}
            function g(v){return this.x-v;}
            function apply(a,k,b){return a[k](b());}
            function one(){return 1;}
            function check(ok){if(!ok)throw Error("method");}
            var a=[f,g];a.x=41;
            for(var i=0;i<800;++i)check(apply(a,i&1,one)===(i&1?40:42));
            check(apply(a,-0,function(){a[0]=g;return 2;})===43);
            check(apply(a,0,one)===40);
            var trace="";
            Object.setPrototypeOf(a,{get 1(){trace+="g";return f;}});
            delete a[1];
            function arg(){trace+="a";return 5;}
            check(apply(a,1,arg)===46 && trace==="ga");
            Object.defineProperty(a,"0",{get(){trace+="t";throw 19;}});
            try{apply(a,0,arg);}catch(e){check(e===19);}
            check(trace==="gat");
            var p=new Proxy(a,{get(t,k){trace+=k;return k==="x"?17:g;}});
            check(apply(p,{toString(){trace+="k";return "2";}},arg)===12);
            check(trace==="gatk2ax");
            function temporary(){return [function(){return this.length;}][0]();}
            for(var j=0;j<200;++j)check(temporary()===1);
            true
        "#;
        for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
            let mut engine = Engine::new();
            engine.set_tier(tier);
            engine.set_tier_threshold(8);
            match engine.eval(source, false).unwrap() {
                Completion::Value(v) => assert_eq!(v, "true", "{tier:?}"),
                Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
            }
        }
    }
}
