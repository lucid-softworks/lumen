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
fn periodic_updates_preserve_aliases_side_effects_and_rounding() {
    let source = r#"
    function bias(){return this.offset;}
    function get(o){return o.v+o.text.length+o.bias();}
    function add(o,n){o.v+=n}
    function reduce(arr,n,mixed) {
      let sum=0;
      for(let j=0;j<n;j++){
        const row=arr[mixed?j%3:1];
        add(row,j&7);
        sum+=get(row);
      }
      return sum;
    }
    const a={v:2,text:"🦡",bias,offset:7};
    const b={offset:2,bias,text:"xyz",v:0};
    const arr=[a,b,a];
    let out=[];
    for(let i=0;i<12;i++)
      out.push(reduce(arr,789+i*13,!!(i%2)),a.v,b.v);
    for(let x of [0.125,-3,9007199254740991,4398046511104]){
      b.v=x;out.push(reduce(arr,1907,true),a.v,b.v);
    }
    let count=0;
    b.v=5;
    Object.defineProperty(b,"offset",{get(){return ++count}});
    out.push(reduce(arr,2181,true),a.v,b.v,count);
    arr[1]=new Proxy(a,{get(t,k){count++;return t[k]}});
    out.push(reduce(arr,2049,true),a.v,b.v,count);
    JSON.stringify(out)
    "#;
    assert_eq!(run(Tier::Bytecode, source), run(Tier::Jit, source));
}

#[test]
fn reduction_with_changed_helper_or_indexed_getter() {
    let source = r#"
    let count=0;
    function read(r){return r.a+r.b}
    function run(arr,n) {
        let total=0;
        for(let i=0;i<n;i++) {
            const x=arr[i&1];
            total+=read(x);
        }
        return total;
    }
    const arr=[{a:1,b:4},{a:2,b:5}];
    const sums=[];
    for(let k=0;k<12;k++) sums.push(run(arr,755+k));
    Object.defineProperty(arr,"0",{get(){count++;return {a:1,b:count}}});
    sums.push(run(arr,900),count);
    read=x=>{count++;return x.a+3};
    sums.push(run(arr,1100),count);
    JSON.stringify(sums)
    "#;
    assert_eq!(run(Tier::Bytecode, source), run(Tier::Jit, source));
}
