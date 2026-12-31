use lumen::{bytecode::Tier, Completion, Engine};

fn run(tier: Tier, src: &str) -> String {
    let mut engine = Engine::new();
    engine.set_tier(tier);
    engine.set_tier_threshold(0);
    match engine.eval(src, false).unwrap() {
        Completion::Value(v) => v,
        Completion::Throw { name, message } => panic!("{tier:?} {name} {message}"),
    }
}

#[test]
fn masked_compound_stores_and_branches_follow_source_order() {
    let src = r#"
        function transform(n, s, width, offset) {
            let code = new Uint8Array(64), regs = new Int32Array(width);
            for (let i=0;i<64;i++) code[i] = (i*117+99)&255;
            for (let i=offset;i<n;i++) {
                let x=code[i&63], k=x&15;
                switch(x>>>6) {
                    case 0: regs[k]+=s;break;
                    case 1: regs[k]^=i;break;
                    case 2: regs[k]-=regs[(k+5)&15];break;
                    default: regs[k]=regs[k]>>>2;
                }
                s=(s+regs[k])|0;
            }
            return [s,...regs];
        }
        let out=[];
        for (let width of [16,9,32,1,16]) for(let n of [0,1,2,9,99,1700,33.2])
            for(let initial of [-21,0,3]) out.push(transform(n,2147483645,width,initial));
        JSON.stringify(out)
    "#;
    assert_eq!(run(Tier::Bytecode, src), run(Tier::Jit, src));
}

#[test]
fn masked_overlapping_views_and_replaced_constructor() {
    let src = r#"
        function compute(n,s) {
            let b=new ArrayBuffer(256), dst=new Uint16Array(b), src=new Uint8Array(b);
            for(let i=0;i<n;i++){
                dst[i&127]=s+i;
                s=(s+src[(i*3)&255])|0;
            }
            return [s,...src];
        }
        let out=[];
        for(let i=0;i<12;i++) out.push(compute(300,-87+i));
        Uint16Array=Int8Array;
        out.push(compute(300,4));
        JSON.stringify(out)
    "#;
    assert_eq!(run(Tier::Bytecode, src), run(Tier::Jit, src));
}
