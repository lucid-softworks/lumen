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

// Take a primitive assignment directly between slots, without temporarily
// acquiring a stack owner. TDZ reads and values requiring drops stay generic.
fn copy_local(a: &mut Asm, src: u16, dst: u16, done: usize) {
    let miss = a.label();
    let from = i32::from(src) * 16;
    let to = i32::from(dst) * 16;
    a.mem(&[0x41, 0x0f, 0xb6], 0x87, from);
    a.bytes(&[0x3c, 1]);
    a.jcc(0x84, miss);
    a.bytes(&[0x3c, 5]);
    a.jcc(0x83, miss);
    a.mem(&[0x41, 0x80], 0xbf, to);
    a.bytes(&[5]);
    a.jcc(0x83, miss);
    a.mem(&[0xf3, 0x41, 0x0f, 0x6f], 0x87, from); // movdqu xmm0,[r15+from]
    a.mem(&[0xf3, 0x41, 0x0f, 0x7f], 0x87, to);
    a.jmp(done);
    a.bind(miss);
}

fn bitwise(op: Op) -> bool {
    matches!(
        op,
        Op::BitAnd | Op::BitOr | Op::BitXor | Op::Shl | Op::Shr | Op::UShr
    )
}

// A Number constant has no observable conversion. Immediate shifts also
// avoid a dependency on cl. Unsigned conversion needs zero-extended eax
// even if the shift count is zero.
fn immediate(a: &mut Asm, op: Op, bits: u64) {
    let n = crate::eval::to_int32(f64::from_bits(bits));
    match op {
        Op::Shl | Op::Shr | Op::UShr => {
            let count = (n & 31) as u8;
            if count != 0 {
                let code = match op {
                    Op::Shl => 0xe0,
                    Op::Shr => 0xf8,
                    _ => 0xe8,
                };
                a.bytes(&[0xc1, code, count]);
            } else if matches!(op, Op::UShr) {
                a.bytes(&[0x89, 0xc0]);
            }
        }
        Op::BitOr | Op::BitXor if n == 0 => (),
        Op::BitAnd if n == -1 => (),
        _ => {
            let code = match op {
                Op::BitAnd => 0x25,
                Op::BitOr => 0x0d,
                Op::BitXor => 0x35,
                _ => unreachable!(),
            };
            a.bytes(&[code]);
            a.bytes(&n.to_le_bytes());
        }
    }
}

// Both Numbers are in xmm0 and xmm1. Reverse the operands for < and <=
// so unordered takes the same edge as a failed ordered comparison.
fn compare_branch(a: &mut Asm, op: Op, no: usize, yes: usize) {
    let reverse = matches!(op, Op::Lt | Op::Le);
    a.bytes(&[0x66, 0x0f, 0x2e, if reverse { 0xc8 } else { 0xc1 }]); // ucomisd
    match op {
        Op::Lt | Op::Gt => a.jcc(0x86, no), // below or equal
        Op::Le | Op::Ge => a.jcc(0x82, no), // below
        Op::EqEq | Op::StrictEq => {
            a.jcc(0x8a, no); // unordered
            a.jcc(0x85, no);
        }
        Op::NotEq | Op::StrictNotEq => {
            a.jcc(0x8a, yes);
            a.jcc(0x84, no);
        }
        _ => unreachable!(),
    }
    a.jmp(yes);
}

// Find a prefix reducing to one result, allowing already-pushed operands.
// Bound both scan cost and the amount of duplicated code per probe.
fn candidate(source: &Source<'_>, pc: usize) -> Option<(usize, usize)> {
    let mut depth = 0usize;
    let mut inputs = 0;
    let mut peak = 0;
    let mut has_bitwise = false;
    let mut best = None;
    for (i, op) in source.jit_ops()[pc..].iter().take(24).enumerate() {
        match *op {
            Op::LoadLocal(_) => (),
            Op::Const(k) if source.jit_const_num(k).is_some() => (),
            Op::Lt
            | Op::Le
            | Op::Gt
            | Op::Ge
            | Op::EqEq
            | Op::StrictEq
            | Op::NotEq
            | Op::StrictNotEq => {
                if has_bitwise
                    && depth == 2
                    && matches!(&source.jit_ops()[pc + i + 1..], [Op::JumpIfFalse(_), _, ..])
                {
                    return Some((pc + i + 1, inputs));
                }
                break;
            }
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
                has_bitwise |= bitwise(*op);
                let extra = 2usize.saturating_sub(depth);
                inputs += extra;
                peak += extra;
                if peak > LIMIT {
                    break;
                }
                depth = depth + extra - 1;
                if has_bitwise && depth == 1 && pc + i + 1 < source.jit_ops().len() {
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

fn commit(
    a: &mut Asm,
    ops: &[Op],
    pcs: &[usize],
    mut end: usize,
    start: i32,
    miss: usize,
) -> usize {
    // The final arithmetic or bitwise operation left its Number in xmm0.
    let (base, off, delta) = match ops[end] {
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
    end
}

pub(super) fn emit(
    a: &mut Asm,
    source: &Source<'_>,
    pcs: &[usize],
    pc: usize,
    integer_entry: Option<(usize, i32)>,
    borrow_probe: Option<usize>,
) -> usize {
    let ops = source.jit_ops();
    if let [Op::LoadLocal(src), Op::StoreLocal(dst), _, ..] = ops[pc..] {
        copy_local(a, src, dst, pcs[pc + 2]);
        return pc + 2;
    }
    let named = matches!(ops[pc], Op::LoadName(..));
    let first = pc + usize::from(named);
    let Some((end, inputs)) = candidate(source, first) else {
        return pc;
    };
    let miss = a.label();
    if named {
        // Only a self-contained numeric key may run with a borrowed
        // receiver. No stack inputs, stores, callbacks or safepoints.
        let Some(probe) = borrow_probe else { return pc };
        let cache = source.site(pc).cache;
        if cache == 0
            || inputs != 0
            || !bitwise(ops[end - 1])
            || !matches!(ops[end], Op::GetElem)
            || end + 1 >= pcs.len()
            || integer_entry.is_none()
        {
            return pc;
        }
        a.bytes(&[0x49, 0xb8]);
        a.bytes(&cache.to_le_bytes());
        a.bytes(&[0x48, 0xb8]);
        a.bytes(&probe.to_le_bytes());
        a.bytes(&[0xff, 0xd0, 0x48, 0x85, 0xc0]);
        a.jcc(0x84, miss);
        a.bytes(&[0x49, 0x89, 0xc2]); // r10 = borrowed receiver, live through key
    }
    let mut stack = [Input::Double; LIMIT];
    let start = -(inputs as i32) * 16;
    for (i, v) in stack[..inputs].iter_mut().enumerate() {
        *v = Input::Memory(5, start + i as i32 * 16); // r13
    }
    let mut depth = inputs;
    for (i, op) in ops[first..end].iter().enumerate() {
        let v = match *op {
            Op::LoadLocal(s) => Input::Memory(7, i32::from(s) * 16), // r15
            Op::Const(k) => Input::Constant(source.jit_const_num(k).unwrap()),
            _ => {
                depth -= 2;
                let l = depth as u8;
                let r = l + 1;
                let lhs = stack[depth];
                let rhs = stack[depth + 1];
                if !bitwise(*op) {
                    lhs.double(a, l, miss);
                    rhs.double(a, r, miss);
                    if let [Op::JumpIfFalse(target), _, ..] = ops[end..] {
                        if first + i + 1 == end
                            && !matches!(op, Op::Add | Op::Sub | Op::Mul | Op::Div)
                        {
                            if start != 0 {
                                a.add_sp(start as i8);
                            }
                            compare_branch(a, *op, pcs[target as usize], pcs[end + 1]);
                            a.bind(miss);
                            return end + 1;
                        }
                    }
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
                    if let Input::Constant(bits) = rhs {
                        immediate(a, *op, bits);
                    } else {
                        rhs.integer(a, r, 1, miss);
                        a.bitop_integer(op);
                    }
                    if first + i + 1 == end {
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
    let op = &ops[end - 1];
    if bitwise(*op) {
        // Keep the final integer in eax until the consumer.
        if let (Some((stub, strong)), Op::GetElem | Op::GetElemLocal(_)) = (integer_entry, ops[end])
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
                if named {
                    // The leaf borrows r10, pushes one result on success,
                    // and preserves the original stack on a miss.
                    a.bytes(&[0xe8]);
                    a.rel32(stub);
                    a.bytes(&[0x85, 0xc0]);
                    a.jcc(0x85, pcs[end + 1]);
                    a.bind(miss);
                    // Allow the original key probe on a name-cache miss.
                    return first;
                }
                super::elements::read(
                    a,
                    stub,
                    slot,
                    super::elements::Key::Integer(start as i8),
                    strong,
                    miss,
                    pcs[end + 1],
                );
                a.bind(miss);
                return end + 1;
            }
        }
        a.bitop_double(op, 0);
    }
    let end = commit(a, ops, pcs, end, start, miss);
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

    #[test]
    fn borrowed_name_rechecks_binding_and_replays_key_conversion() {
        let script = r#"
            var view=new Uint8Array([3,5]), log="";
            function read(i) { return view[(i+1)>>1] }
            for (var i=0;i<80;i++) read(i&1);
            var a=read({valueOf(){log+="k";view=[7,11];return 1}});
            var b=read(1);
            Object.defineProperty(view,1,{get(){log+="g";return this[0]}});
            var c=read(1);
            view=new Proxy([1,13],{get(t,k){log+=k;return t[k]}});
            var d=read(1);
            view=null;
            try {read({valueOf(){log+="t";throw "!"}})} catch(e) {log+=e}
            [a,b,c,d,log].join(",");
        "#;
        assert_eq!(evaluate(Tier::Jit, script), "5,11,7,13,kg1t!");
    }

    #[test]
    fn primitive_moves_and_numeric_conditions_preserve_values() {
        let script = r#"
            function test(x,y,z) {
                var a=x,b=y,c=z;
                a=b; b=c; c=x;
                var mask=0;
                if ((x>>>32)<y) mask|=1;
                if ((x>>33)<=y) mask|=2;
                if ((x&-1)>y) mask|=4;
                if ((x^0)>=y) mask|=8;
                if ((x|0)==y) mask|=16;
                if ((x>>>0)!==y) mask|=32;
                if ((x<<-1)===y) mask|=64;
                if ((x>>>0)!=(y>>>0)) mask|=128;
                return [a===y,b===z,c===x,mask].join(",");
            }
            var values=[-0,1,-1,2147483648,4294967295,NaN,Infinity,-Infinity,
                -1.75,1e28,"2",null,true,false,undefined,{valueOf(){return 3}}];
            var out=[];
            for(var i of values) for(var j of values) out.push(test(i,j,3n));
            out.join(";");
        "#;
        assert_eq!(evaluate(Tier::Jit, script), evaluate(Tier::Interp, script));
    }

    #[test]
    fn borrowed_reads_handle_view_changes_and_misses() {
        let script = r#"
            var buf=new ArrayBuffer(64), view, log="";
            function bits(i,dst) {
                dst=view[i>>>0]|0;
                return [dst,view[i&7]>>>0,view[i>>0]>>>3,view[i|0]^255].join(",");
            }
            var rows=[];
            for(var C of [Int8Array,Uint8Array,Int16Array,Uint16Array,Int32Array,
                          Uint32Array,Float32Array,Float64Array,Uint8ClampedArray]) {
                view=new C(buf,8);
                for(var i=0;i<64;i++) {
                    view[0]=i%2 ? -12.75 : 4294967295;
                    rows.push(bits(0,i%3 ? 1 : {}));
                }
                rows.push(bits(-1,0), bits(400,0));
            }
            view=[{valueOf(){log+="v";return 17}}];
            rows.push(bits(0,0));
            view={get 0(){log+="g";return -1}};
            rows.push(bits(0,0));
            view=new BigInt64Array(1);
            try {bits(0,0)} catch(e) {log+=e.name}
            rows.join(";")+log;
        "#;
        assert_eq!(evaluate(Tier::Jit, script), evaluate(Tier::Interp, script));
    }
}
