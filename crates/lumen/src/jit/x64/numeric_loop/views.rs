//! Loop-invariant, unshared views in volatile SysV registers rsi and rdi.
//! An iteration is a transaction until its one store. All potentially
//! failing operations must precede the first write, so a guard can restart
//! at the loop header without replaying earlier iterations.
use super::super::{scalar, typed};
use super::{Asm, Source};
#[path = "range.rs"]
mod range;

#[derive(Default)]
pub(super) struct Views {
    receivers: Vec<Receiver>,
    accesses: Vec<(usize, usize)>,
    pending: Vec<(usize, u8)>,
}

#[derive(PartialEq)]
enum Receiver {
    Name(usize),
    Local(u16),
}

impl Views {
    pub(super) fn range(
        &self,
        a: &mut Asm,
        source: &Source<'_>,
        plan: &super::Plan,
        head: usize,
        jump: usize,
        miss: usize,
        exit: usize,
        interrupted: usize,
    ) {
        range::emit(a, source, plan, head, jump, miss, exit, interrupted);
    }
    pub(super) fn active(&self) -> bool {
        !self.accesses.is_empty()
    }
    // Arithmetic may not consume a deferred object operand.
    pub(super) fn floor(&self) -> u8 {
        self.pending.last().map_or(0, |&(_, depth)| depth)
    }
    pub(super) fn name(&mut self, pc: usize, depth: u8) {
        self.pending.push((pc, depth));
    }
    pub(super) fn access(&mut self, pc: usize, slot: Option<u16>, base: u8) -> Option<()> {
        let receiver = match slot {
            Some(slot) if base >= self.floor() => Receiver::Local(slot),
            Some(_) => return None,
            None => {
                let (name, depth) = self.pending.pop()?;
                if depth != base {
                    return None;
                }
                Receiver::Name(name)
            }
        };
        let id = self
            .receivers
            .iter()
            .position(|r| *r == receiver)
            .unwrap_or_else(|| {
                self.receivers.push(receiver);
                self.receivers.len() - 1
            });
        self.accesses.push((pc, id));
        Some(())
    }
    pub(super) fn valid(&self, slots: &[u16]) -> bool {
        self.pending.is_empty()
            && self.receivers.len() <= 2
            && self
                .receivers
                .iter()
                .all(|r| !matches!(r, Receiver::Local(s) if slots.contains(s)))
    }
    pub(super) fn guard(
        &self,
        a: &mut Asm,
        source: &Source<'_>,
        layout: &crate::value::JitLayout,
        borrow: Option<usize>,
        miss: usize,
    ) -> bool {
        if !self.active() {
            return true;
        }
        if !layout.valid {
            return false;
        }
        for (id, r) in self.receivers.iter().enumerate() {
            match *r {
                Receiver::Name(pc) => {
                    let Some(borrow) = borrow else { return false };
                    let binding = source.site(pc).cache;
                    if binding == 0 {
                        return false;
                    }
                    scalar::owner(a, binding, borrow, miss);
                }
                Receiver::Local(slot) => {
                    let off = i32::from(slot) * 16;
                    a.load_byte_r15(off);
                    a.bytes(&[0x83, 0xf8, 8]);
                    a.jcc(0x85, miss);
                    a.mem(&[0x4d, 0x8b], 0x97, off + 8);
                }
            }
            // Resolve the current cache entry without reading its bytes.
            // Empty views can never satisfy an indexed Number operation.
            a.bytes(&[0x31, 0xc0]);
            typed::probe(a, layout, miss, None);
            a.bytes(&[0x4c, 0x89, 0xc6 + id as u8]);
        }
        true
    }
    pub(super) fn select(&self, a: &mut Asm, pc: usize) {
        let (_, id) = self.accesses.iter().find(|(at, _)| *at == pc).unwrap();
        a.bytes(&[0x49, 0x89, 0xf0 + (*id as u8) * 8]); // mov r8,rsi/rdi
    }
}

#[cfg(test)]
mod tests {
    use crate::{bytecode::Tier, Completion, Engine};

    #[test]
    fn loop_guards_preserve_aliases_and_exit_state() {
        let source = r#"
            function check(x){if(!x) throw Error("guard");}
            var from=new Int32Array(8), to=from.subarray(1), limit=6;
            function propagate(){
                var i=0;
                for (;i<limit;i++) to[i]=from[i]+1;
                return i;
            }
            function shift(a,b,n){
                var i=0;
                for(;i<n;++i) b[i]=a[i]>>1;
                return i;
            }
            for(var r=0;r<80;r++){
                from[0]=r;
                check(propagate()===6 && from[6]===r+6);
                check(shift(from,to,5)===5 && from[5]===(r>>5));
            }
            from=new Float64Array([1,2,3,4]);
            to=new Float64Array(8);
            limit=8;
            check(propagate()===8 && to[3]===5 && Number.isNaN(to[4]));
            from[2]=2**65;
            check(shift(from,to,6)===6 && to[1]===1 && to[2]===0 && to[3]===2);
            var record="";
            to=new Proxy({}, {set(o,k,v){record+=k; if(k==="3") throw 100;return true;}});
            try{propagate();}catch(e){check(e===100);}
            check(record==="0123");
            var buf=new ArrayBuffer(32,{maxByteLength:80});
            to=new Int32Array(buf);
            from=new Int32Array([6,7,8,9,10,11,12,13]);
            check(propagate()===8 && to[7]===14);
            buf.resize(12);
            check(propagate()===8 && to[2]===9 && to[3]===undefined);
            buf.resize(80);
            check(propagate()===8 && to[7]===14);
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
