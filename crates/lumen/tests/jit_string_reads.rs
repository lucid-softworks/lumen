//! Inline string reads, substring and Math.max must agree with the interpreter on every guard miss.
use lumen::{bytecode::Tier, Completion, Engine};

fn check(source: &str) {
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(0);
        let prelude =
            "function is(a,b){if(!Object.is(a,b))throw new Error(String(a)+' is not '+String(b));}";
        match engine.eval(&format!("{prelude}\n{source}"), false).unwrap() {
            Completion::Value(_) => {}
            Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
        }
    }
}

#[test]
fn string_elements_check_kind_encoding_and_index() {
    check(
        r#"
        function local(s,i) { return s[i]; }
        function last(s) { return s[s.length-1]; }
        function temporary(s,i) { return (s+"!")[i]; }
        for (let i=0;i<1000;i++) {
            is(local("abc",i%3),"abc"[i%3]); is(last("abc"),"c"); is(temporary("ab",2),"!");
        }
        is(local("abc",-0),"a");
        for (const key of [3,-1,0.5,NaN,Infinity,-Infinity,2**32,2**63,2**64]) {
            is(local("abc",key),undefined); is(temporary("ab",key),undefined);
        }
        is(local("abc","1"),"b"); is(local("abc","length"),3); is(last(""),undefined);
        is(local("aé",1),"é"); is(last("a😀"),"\ude00"); is(local("\0",0),"\0");
        is(local([7,8],1),8); is(local(new String("xy"),1),"y"); is(local({1:"own"},1),"own");
        String.prototype[5]="inherited"; is(local("abc",5),"inherited"); is(local("abcdef",5),"f");
        delete String.prototype[5];
        for (const value of [null,undefined]) {
            let name; try { local(value,0); } catch (e) { name=e.name; } is(name,"TypeError");
        }
    "#,
    );
}

#[test]
fn string_elements_keep_the_receiver_alive() {
    check(
        r#"
        function reads(s) { return s[0]+s[s.length-1]+s[0]; }
        for (let i=0;i<5000;i++) {
            const s="k".concat(i,"z"); is(reads(s),"kzk"); is(s,"k"+i+"z");
        }
        let unit="q"; for (let i=0;i<5000;i++) unit=unit[0]; is(unit,"q");
    "#,
    );
}

#[test]
fn substring_and_max_observe_replacement_and_coercion() {
    check(
        r#"
        function sub(s,a,b) { return s.substring(a,b); }
        function max(a,b) { return Math.max(a,b); }
        for (let i=0;i<1000;i++) { is(sub("abcdef",1,4),"bcd"); is(max(i,3),i>3?i:3); }
        is(sub("abcdef",4,1),"bcd"); is(sub("abcdef",NaN,Infinity),"abcdef"); is(sub("abcdef",2.9,-1),"ab");
        is(sub("abcdef",3,3),""); is(sub("abcdef",2,3),"c"); is(sub("aé😀b",1,3),"é\ud83d");
        let log="";
        const bound=(n,t)=>({valueOf(){log+=t;return n;}});
        is(sub("abcdef",bound(1,"a"),bound(3,"b")),"bc"); is(max(bound(1,"c"),bound(2,"d")),2); is(log,"abcd");
        is(sub.call(null,new String("abc"),0,2),"ab"); is(sub({substring(){return this.x;},x:9},0,1),9);
        is(max(0,-0),0); is(max(-0,0),0); is(max(-0,-0),-0); is(max(NaN,1),NaN); is(max(1,NaN),NaN);
        is(max(-Infinity,Infinity),Infinity); is(max(-Infinity,-Infinity),-Infinity); is(max(-2,-3),-2);
        let name; try { max(1,1n); } catch (e) { name=e.name; } is(name,"TypeError");
        String.prototype.substring=function(){return "patched";}; Math.max=()=>"max";
        is(sub("abcdef",1,4),"patched"); is(max(1,2),"max");
    "#,
    );
}

#[test]
fn recursion_through_the_inline_paths_still_overflows() {
    // Debug frames need more native stack than a test thread has.
    std::thread::Builder::new()
        .stack_size(1 << 30)
        .spawn(|| {
            check(
                r#"
        function deep(s) { return Math.max(1,deep(s.substring(0,s.length-1)+s[0])); }
        for (let i=0;i<3;i++) {
            let name; try { deep("abc"); } catch (e) { name=e.name; } is(name,"RangeError");
        }
    "#,
            )
        })
        .unwrap()
        .join()
        .unwrap();
}
