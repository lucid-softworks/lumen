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
fn ascii_prefixes_preserve_wide_paths_and_getters() {
    let source = r#"
    let slow = 0;
    function unitAt(i){
        const code = this.text.charCodeAt(i);
        if(code <= 127 || code >= 512) return code;
        slow++;
        return -1;
    }
    function classify(c, mode){
        if(c<34) return c===20;
        if(c<65) return false;
        if(c<91) return true;
        if(c<128) return c===95;
        slow++;
        return mode;
    }
    function count(obj, n) {
        let v=0;
        for(let i=0;i<n;++i){
            const x=obj.unitAt(i%8);
            v+=classify(x,!!(i&1)) ? 1:0;
        }
        return v;
    }
    const obj={text:"aBPq_2AZ",unitAt};
    const results=[];
    for(let i=0;i<20;i++) results.push(count(obj,1200));
    obj.text="ABéß_ℤ😉";
    results.push(count(obj,1200));
    obj.text="AZ";
    results.push(count(obj,1200));
    const saved=String.prototype.charCodeAt;
    String.prototype.charCodeAt=function(i){slow++;return 67;};
    results.push(count(obj,1200));
    String.prototype.charCodeAt=saved;
    Object.defineProperty(obj,"text",{get(){slow++; return "BbCcDDFF"}});
    results.push(count(obj,1200));
    results.push(slow);
    results.join(":")
    "#;
    assert_eq!(run(Tier::Jit, source), run(Tier::Interp, source));
}
