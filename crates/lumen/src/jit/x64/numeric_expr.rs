//! Keep short number expressions containing bitwise operations in registers.
//! The stack and locals are unchanged until commit. Every guard can restart
//! at the first ordinary template, and interior branch targets remain valid.
use super::{Asm, Op, Source};

// XMM0..5 are volatile on both x64 ABIs. Stack position determines the
// register. Constants stay virtual and integer results retain their low bits.
const LIMIT: usize = 6;

#[derive(Clone, Copy)]
enum Input {
    Memory(u8, i32),
    Constant(u64),
    Double,
    Integer { unsigned: bool },
}

impl Input {
    fn double(self, a: &mut Asm, reg: u8, miss: usize) {
        let dst = reg << 3;
        match self {
            Self::Memory(base, off) => {
                a.mem(&[0x41, 0x80], 0xb8 | base, off);
                a.bytes(&[4]);
                a.jcc(0x85, miss);
                a.mem(&[0xf2, 0x41, 0x0f, 0x10], 0x80 | dst | base, off + 8);
            }
            Self::Constant(bits) => {
                a.bytes(&[0x48, 0xb8]);
                a.bytes(&bits.to_le_bytes());
                a.bytes(&[0x66, 0x48, 0x0f, 0x6e, 0xc0 | dst]);
            }
            Self::Double => (),
            Self::Integer { unsigned } => {
                a.bytes(&[0x66, 0x0f, 0x7e, 0xc0 | dst]); // movd eax,xmm
                a.bytes(&[0xf2]);
                if unsigned {
                    a.bytes(&[0x48]);
                }
                a.bytes(&[0x0f, 0x2a, 0xc0 | dst]);
            }
        }
    }

    // ToInt32 into eax (lhs) or ecx (rhs). For bitwise operators Boolean
    // inputs also have a side-effect-free conversion.
    fn integer(self, a: &mut Asm, reg: u8, out: u8, miss: usize) {
        match self {
            Self::Integer { .. } => a.bytes(&[0x66, 0x0f, 0x7e, 0xc0 | reg << 3 | out]),
            Self::Constant(bits) => {
                a.bytes(&[0xb8 | out]);
                a.bytes(&crate::eval::to_int32(f64::from_bits(bits)).to_le_bytes());
            }
            Self::Memory(base, off) => {
                let boolean = a.label();
                let done = a.label();
                a.mem(&[0x41, 0x80], 0xb8 | base, off);
                a.bytes(&[4]);
                a.jcc(0x85, boolean);
                a.mem(&[0xf2, 0x49, 0x0f, 0x2c], 0x80 | out << 3 | base, off + 8);
                check_conversion(a, out, miss);
                a.jmp(done);
                a.bind(boolean);
                a.mem(&[0x41, 0x80], 0xb8 | base, off);
                a.bytes(&[3]);
                a.jcc(0x85, miss);
                a.mem(&[0x41, 0x0f, 0xb6], 0x80 | out << 3 | base, off + 1);
                a.bind(done);
            }
            Self::Double => {
                a.bytes(&[0xf2, 0x48, 0x0f, 0x2c, 0xc0 | out << 3 | reg]);
                check_conversion(a, out, miss);
            }
        }
    }
}

fn check_conversion(a: &mut Asm, out: u8, miss: usize) {
    // Only the cvttsd2si sentinel i64::MIN overflows when subtracting one.
    a.bytes(&[0x48, 0x83, 0xf8 | out, 1]);
    a.jcc(0x80, miss);
}

// Find a prefix reducing to one result, allowing already-pushed operands.
// Bound both scan cost and the amount of duplicated code per probe.
fn candidate(source: &Source<'_>, pc: usize) -> Option<(usize, usize)> {
    let mut depth = 0usize;
    let mut inputs = 0;
    let mut peak = 0;
    let mut bitwise = false;
    let mut best = None;
    for (i, op) in source.jit_ops()[pc..].iter().take(24).enumerate() {
        match *op {
            Op::LoadLocal(_) => (),
            Op::Const(k) if source.jit_const_num(k).is_some() => (),
            Op::BitAnd
            | Op::BitOr
            | Op::BitXor
            | Op::Shl
            | Op::Shr
            | Op::UShr
            | Op::Add
            | Op::Sub
            | Op::Mul
            | Op::Div => {
                bitwise |= !matches!(op, Op::Add | Op::Sub | Op::Mul | Op::Div);
                let extra = 2usize.saturating_sub(depth);
                inputs += extra;
                peak += extra;
                if peak > LIMIT {
                    break;
                }
                depth = depth + extra - 1;
                if bitwise && depth == 1 && pc + i + 1 < source.jit_ops().len() {
                    best = Some((pc + i + 1, inputs));
                }
                continue;
            }
            _ => break,
        }
        depth += 1;
        peak = peak.max(depth);
        if peak > LIMIT {
            break;
        }
    }
    best
}

pub(super) fn emit(
    a: &mut Asm,
    source: &Source<'_>,
    pcs: &[usize],
    pc: usize,
    integer_entry: Option<(usize, i32)>,
) -> usize {
    let Some((mut end, inputs)) = candidate(source, pc) else {
        return pc;
    };
    let miss = a.label();
    let mut stack = [Input::Double; LIMIT];
    let start = -(inputs as i32) * 16;
    for (i, v) in stack[..inputs].iter_mut().enumerate() {
        *v = Input::Memory(5, start + i as i32 * 16); // r13
    }
    let mut depth = inputs;
    let ops = source.jit_ops();
    for (i, op) in ops[pc..end].iter().enumerate() {
        let v = match *op {
            Op::LoadLocal(s) => Input::Memory(7, i32::from(s) * 16), // r15
            Op::Const(k) => Input::Constant(source.jit_const_num(k).unwrap()),
            _ => {
                depth -= 2;
                let l = depth as u8;
                let r = l + 1;
                let lhs = stack[depth];
                let rhs = stack[depth + 1];
                if matches!(op, Op::Add | Op::Sub | Op::Mul | Op::Div) {
                    lhs.double(a, l, miss);
                    rhs.double(a, r, miss);
                    let ins = match op {
                        Op::Add => 0x58,
                        Op::Sub => 0x5c,
                        Op::Mul => 0x59,
                        _ => 0x5e,
                    };
                    a.bytes(&[0xf2, 0x0f, ins, 0xc0 | l << 3 | r]);
                    Input::Double
                } else {
                    lhs.integer(a, l, 0, miss);
                    rhs.integer(a, r, 1, miss);
                    a.bitop_integer(op);
                    if pc + i + 1 == end {
                        // Keep the final integer in eax until the consumer.
                        if let (Some((stub, strong)), Op::GetElem | Op::GetElemLocal(_)) =
                            (integer_entry, ops[end])
                        {
                            if end + 1 < pcs.len() {
                                let slot = match ops[end] {
                                    Op::GetElemLocal(s) => Some(s),
                                    _ => None,
                                };
                                // Negative keys and 2^32-1 require property lookup.
                                a.bytes(&[0x83, 0xf8, 0xff]); // cmp eax,-1
                                a.jcc(if matches!(op, Op::UShr) { 0x84 } else { 0x8e }, miss);
                                a.bytes(&[0x89, 0xc0]); // zero extend
                                super::elements::read(
                                    a,
                                    stub,
                                    slot,
                                    strong,
                                    miss,
                                    pcs[end + 1],
                                    Some(start as i8),
                                );
                                a.bind(miss);
                                return end + 1;
                            }
                        }
                        a.bitop_double(op, 0);
                        break;
                    }
                    a.bytes(&[0x66, 0x0f, 0x6e, 0xc0 | l << 3]); // movd xmm,eax
                    Input::Integer {
                        unsigned: matches!(op, Op::UShr),
                    }
                }
            }
        };
        stack[depth] = v;
        depth += 1;
    }
    // The final arithmetic or bitwise operation left its Number in xmm0.
    let (base, off, delta) = match source.jit_ops()[end] {
        Op::StoreLocal(s) if end + 1 < pcs.len() => {
            let off = i32::from(s) * 16;
            a.mem(&[0x41, 0x80], 0xbf, off);
            a.bytes(&[5]);
            a.jcc(0x83, miss); // needs a drop
            end += 1;
            (7, off, start)
        }
        _ => (5, start, start + 16),
    };
    a.mem(&[0x41, 0xc6], 0x80 | base, off);
    a.bytes(&[4]);
    a.mem(&[0xf2, 0x41, 0x0f, 0x11], 0x80 | base, off + 8);
    if delta != 0 {
        a.add_sp(delta as i8);
    }
    a.jmp(pcs[end]);
    a.bind(miss);
    end
}

#[cfg(test)]
mod tests {
    use crate::{bytecode::Tier, Completion, Engine};

    fn evaluate(tier: Tier, script: &str) -> String {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(0);
        match engine.eval(script, false).unwrap() {
            Completion::Value(v) => v,
            Completion::Throw { name, message } => panic!("{name} {message}"),
        }
    }

    #[test]
    fn bitwise_intermediates_and_branch_entries() {
        let script = r#"
            function mix(a,b,c,d,e,f,g) {
                var x = ((a+b)|0) + ((d>>>c)^e) - ((a>>e)&(b<<d));
                var y = (b>>>a)*(c|0) + ((e&a)/(b|d));
                var t = (a+(b+(c+(d+(e+((f|g)>>>3))))))|0;
                var u = (a>c)&(d<b)|(b>a);
                var v = ((a ? c : b) + (d ? e : f)) >>> g;
                return [x,y,t,u,v,1/y].join(",");
            }
            var inputs=[true,false,null,undefined,NaN,Infinity,-Infinity,-0,1.99,-2.3,
                0,31,-63,2147483648,4294967295,-4294967297,2**63,-(2**63),2**65,1e27,"7"];
            var result=[];
            for(var i=0;i<84;i++) {
                result.push(mix(inputs[i%inputs.length],-1,i,35-i,inputs[i>>2],i%3,i*i));
            }
            result.join(";");
        "#;
        assert_eq!(evaluate(Tier::Jit, script), evaluate(Tier::Interp, script));
    }

    #[test]
    fn guard_miss_replays_coercions_once_in_order() {
        let script = r#"
            var log="";
            function calc(x,y,z) {
                var dst=z;
                dst=((x+1) << y) ^ z;
                return dst;
            }
            for (var i=0;i<100;i++) calc(i,2,3);
            var obj={valueOf(){ log+="y"; return 2 }};
            var z={valueOf(){ log+="z"; throw "!" }};
            var a=calc("3",obj,1);
            try {calc(4,obj,z)} catch(e){ log+=e }
            try {calc(0,2,1n)} catch(e){ log+=e.name }
            [a,log,calc(2,1,false)].join(",");
        "#;
        assert_eq!(evaluate(Tier::Jit, script), "125,yyz!TypeError,6");
    }

    #[test]
    fn integer_keys_preserve_receivers_and_property_lookup() {
        let script = r#"
            var log = "", arr = [11,,33], proto = [];
            Object.defineProperty(proto, 1, {get() {log+="p"; return this[0]+1}});
            Object.setPrototypeOf(arr,proto);
            arr[-1]=44;
            arr[4294967295]=55;
            arr[2147483648]=66;
            function signed(a,x) {return a[x|0]}
            function unsigned(x) {return arr[x>>>0]}
            function key(x) {log+="k"; return x}
            function read(a,x) {return a[key(x)>>1]}
            var values = [];
            for (var i=0;i<100;i++) {
                signed(arr,0); unsigned(2); read(arr,4);
            }
            log="";
            for (var n of [-1,0,1,2,2147483648,4294967295,NaN,Infinity,1e30]) {
                values.push(signed(arr,n),unsigned(n),read(arr,n));
            }
            values.push(read(new Uint8Array([3,7]),2), read("ok",2));
            values.push(signed(arr,{valueOf(){log+="v";return 1}}));
            values.join(",")+log;
        "#;
        assert_eq!(evaluate(Tier::Jit, script), evaluate(Tier::Interp, script));
    }
}
