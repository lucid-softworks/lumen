//! Borrow intermediate owners in a chain of ordinary data reads. Keep
//! the root live and the JS stack untouched until every probe succeeds.
use super::{
    emit_prop_receiver, emit_prop_word, numeric_call, predicates, prop_probe_offsets, Asm, Op,
    PropRecv, Source,
};
use crate::value::JitLayout;

// Produces a borrowed packed word in rdx. The caller must preserve
// the root and avoid reentry until the value is consumed.
pub(super) fn borrow_chain(
    a: &mut Asm,
    source: &Source<'_>,
    layout: &JitLayout,
    offsets: [i32; 11],
    pc: usize,
    end: usize,
    root: PropRecv,
    miss: usize,
) {
    for i in pc..end {
        let recv = if i == pc {
            Some(root)
        } else {
            predicates::unpack_object(a, miss);
            None
        };
        let site = source.site(i);
        if let Some(st) = site.preferred.filter(|st| st.depth == 0) {
            if !emit_prop_word(a, layout, st, recv, miss) {
                a.jmp(miss);
            }
        } else {
            if let Some(r) = recv {
                emit_prop_receiver(a, r, miss);
            }
            a.bytes(&[0x4d, 0x89, 0xd3]); // r11=receiver
            numeric_call::own_entry_tag::<1>(
                a,
                layout,
                offsets,
                site.cache,
                layout.exotic_none_tag,
                miss,
            );
            a.mem(&[0x48, 0x8b], 0x90, offsets[9]);
        }
    }
}

pub(super) fn emit(
    a: &mut Asm,
    source: &Source<'_>,
    layout: &JitLayout,
    pcs: &[usize],
    pc: usize,
    element_stub: &mut Option<usize>,
) -> Option<usize> {
    let ops = source.jit_ops();
    let (root, chain_end, index, end) = match ops.get(pc..)? {
        [Op::LoadLocal(key), Op::GetElemLocal(array), Op::StoreLocal(_), ..] => {
            (PropRecv::Slot(*array), pc, Some(*key), pc + 2)
        }
        [Op::GetPropLocal(..) | Op::GetPropThis(..), ..] => {
            let root = match ops[pc] {
                Op::GetPropLocal(s, ..) => PropRecv::Slot(s),
                _ => PropRecv::This,
            };
            let mut end = pc + 1;
            while end - pc < 8 && matches!(ops.get(end), Some(Op::GetProp(..))) {
                end += 1;
            }
            match &ops[end..] {
                [Op::LoadLocal(key), Op::GetElem, Op::StoreLocal(_), ..] => {
                    (root, end, Some(*key), end + 2)
                }
                _ => (root, end, None, end),
            }
        }
        _ => return None,
    };
    let slot = match ops.get(end)? {
        Op::StoreLocal(s) => Some(i32::from(*s) * 16),
        _ if end > pc + 1 => None,
        _ => return None,
    };
    let exit = end + usize::from(slot.is_some());
    let done = *pcs.get(exit)?;
    let offsets = prop_probe_offsets(layout)?;
    let miss = a.label();
    if chain_end == pc {
        emit_prop_receiver(a, root, miss);
    } else {
        borrow_chain(a, source, layout, offsets, pc, chain_end, root, miss);
        if index.is_some() {
            predicates::unpack_object(a, miss);
        }
    }
    if let Some(key) = index {
        // Neither the receiver nor the key has been copied to the stack.
        // Only a present own data element can finish the borrowed read.
        let off = i32::from(key) * 16;
        a.mem(&[0x41, 0x80], 0xbf, off);
        a.bytes(&[4]);
        a.jcc(0x85, miss);
        a.mem(&[0xf2, 0x41, 0x0f, 0x10], 0x87, off + 8);
        let stub = *element_stub.get_or_insert_with(|| a.label());
        a.bytes(&[0xe8]);
        a.rel32(stub);
        a.bytes(&[0x85, 0xc0]);
        a.jcc(0x84, miss);
    }
    if let Some(off) = slot {
        // Save the old owner only when replacing a reference. Decline a
        // final drop before cloning the borrowed result, even on aliases.
        let ready = a.label();
        a.bytes(&[0x45, 0x31, 0xc0]); // r8=null
        a.mem(&[0x41, 0x80], 0xbf, off);
        a.bytes(&[5]);
        a.jcc(0x82, ready);
        a.jcc(0x84, miss);
        a.mem(&[0x4d, 0x8b], 0x87, off + 8);
        a.mem(&[0x49, 0x83], 0xb8, offsets[10]);
        a.bytes(&[1]);
        a.jcc(0x86, miss);
        a.bind(ready);
        super::decode_packed(a, offsets[10], miss);
        a.store_pair_r15(off);
        a.bytes(&[0x4d, 0x85, 0xc0]);
        a.jcc(0x84, done);
        a.mem(&[0x49, 0xff], 0x88, offsets[10]);
    } else {
        super::clone_packed(a, offsets[10], miss);
    }
    a.jmp(done);
    a.bind(miss);
    Some(exit)
}

#[cfg(test)]
#[test]
fn borrow_until_commit_then_release_the_old_slot() {
    use crate::{bytecode::Tier, Completion, Engine};
    for tier in [Tier::Interp, Tier::Jit] {
        let mut e = Engine::new();
        e.set_tier(tier);
        e.set_tier_threshold(0);
        let code = r#"
            function replace(a,old){old=a.link.value;return old}
            const root={link:{value:0}}, symbol=Symbol('s'), shared={};
            const list=[false,true,0,-0,NaN,null,undefined,root,shared,symbol,'str',1n];
            for(let i=0;i<1000;i++){
                let v=list[i%list.length];
                root.link.value=v;
                if(!Object.is(replace(root,list[(i+1)%list.length]),v)) throw 'value';
                if(!Object.is(replace(root,{}),v))throw 'owner';
            }
            let log=[];
            root.link={get value(){log.push('read');return root}};
            log.push(replace(root,root)===root);
            root.link=new Proxy(shared,{get(t,k){log.push(k);throw 9}});
            try{replace(root,shared)}catch(e){log.push(e)}
            log.join(',')
        "#;
        match e.eval(code, false).unwrap() {
            Completion::Value(v) => assert_eq!(v, "read,true,value,9"),
            Completion::Throw { name, message } => panic!("{name}: {message}"),
        }
    }
}

#[cfg(test)]
#[test]
fn borrowed_indices_keep_owners_and_fall_back_on_holes() {
    use crate::{bytecode::Tier, Completion, Engine};
    let script = r#"
        function nested(o,k,t){ t=o.arr[k];return t; }
        function replace(a,k){ a=a[k];return a; }
        let log=[], q={}, a=[q,-0,NaN,4,5],o={arr:a};
        for(let i=0;i<800;i++){
            let k=i%5;
            if(!Object.is(nested(o,k,q),a[k])||!Object.is(replace(a,k),a[k]))throw i;
        }
        log.push(replace(a,-0)===q);
        delete a[0];
        Object.setPrototypeOf(a,{get 0(){log.push("proto");return 7}});
        log.push(nested(o,0,1));
        Object.defineProperty(a,2,{get(){log.push('get');throw 6}});
        try{replace(a,2)}catch(e){log.push(e)}
        log.push(nested(o,{toString(){o.arr=[11];return '3'}},a),o.arr[0]);
        log.push(replace(new Proxy(a,{get(t,k){log.push(k);return 13}}),1));
        let view=new Float64Array([4,-0,NaN]);
        for(let i=0;i<300;i++){
            let k=i%3;
            if(!Object.is(replace(view,k),view[k])||!Object.is(nested({arr:view},k,q),view[k]))throw "typed";
        }
        log.push(replace([a],0)===a,replace({0:8},0),replace([9n],0));
        log.join(',')
    "#;
    for tier in [Tier::Interp, Tier::Jit] {
        let mut e = Engine::new();
        e.set_tier(tier);
        e.set_tier_threshold(0);
        match e.eval(script, false).unwrap() {
            Completion::Value(v) => assert_eq!(v, "true,proto,7,get,6,4,11,1,13,true,8,9"),
            Completion::Throw { name, message } => panic!("{name}: {message}"),
        }
    }
}
