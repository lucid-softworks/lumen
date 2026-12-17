use lumen::{bytecode::Tier, Completion, Engine};

fn compare(source: &str) {
    let run = |tier, threshold| {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(threshold);
        match engine.eval(source, false).unwrap() {
            Completion::Value(v) => v,
            Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
        }
    };
    let expected = run(Tier::Interp, 0);
    for threshold in [0, 8] {
        assert_eq!(run(Tier::Jit, threshold), expected);
    }
}

#[test]
fn length_preserves_owners_and_falls_back_for_utf16_and_accessors() {
    compare(
        r#"
        function direct(s) { return s.length; }
        function nested(o) { return o.s.length; }
        function temporary(a,b) { return (a+b).length; }
        function receiver() { 'use strict'; return this.length; }
        let box={s:'initial'}, kept=box.s, hits=0, out=[];
        for(let i=0;i<200;i++) {
            box.s += 'a';
            out.push(direct(box.s),nested(box),temporary(box.s,'x'),receiver.call(box.s));
        }
        for(let s of ['', 'λ', '😀', '\ud800', 'ab\0cd', [1,2], new String('xyz'),
                     {get length(){hits++;return 19}}]) {
            box.s=s;
            out.push(direct(s),nested(box),receiver.call(s));
        }
        Object.defineProperty(box,'s',{get(){hits++;throw 42}});
        try { nested(box) } catch(e) { out.push(e) }
        try { direct(null) } catch(e) { out.push(e.name) }
        out.push(kept,hits,temporary('a','😀'));
        out.join(',')
        "#,
    );
}

#[test]
fn numeric_calls_deopt_before_coercion_and_observe_replacements() {
    compare(
        r#"
        function bits(x,y) { return ((x << y) ^ (x >>> y)) | ((x & y) >> 3); }
        function apply(fn,x,y) { return fn(x,y); }
        let rec={n:-1, f(x){return (this.n + x) >>> 0}};
        function use(o,x){return o.f(x);}
        let out=[], log='';
        for(let i=0;i<300;i++) out.push(apply(bits,i-55,i),use(rec,i),bits(i,i+1));
        for(let v of [0,-0,-2.9,33,4294967295,2**52,2**63,-(2**63),NaN,Infinity,-Infinity]) {
            out.push(apply(bits,v,5),apply(bits,7,v),use(rec,v));
        }
        let a={valueOf(){log+='a';return -19}}, b={valueOf(){log+='b';return 33}};
        out.push(apply(bits,a,b));
        try { apply(bits,a,{valueOf(){log+='!';throw 17}}) } catch(e){out.push(e)}
        for(let v of [Symbol(),1n]) try { apply(bits,v,1) } catch(e){out.push(e.name)}
        Object.defineProperty(rec,'n',{get(){log+='n';return -4}});
        out.push(use(rec,3));
        rec.f=function(x){log+='f';return x};
        out.push(use(rec,7),apply((x,y)=>x-y,4,8),log);
        out.join(',')
        "#,
    );
}

#[test]
fn absent_properties_recheck_every_prototype_and_the_end_of_the_chain() {
    compare(
        r#"
        function read(o) { return o.optional; }
        function nested(holder) { return holder.current.optional; }
        function invoke(o) { return o.optional(); }
        let log=[], hits=0;
        for(let depth=1;depth<=5;depth++){
            let last=Object.create(null), o=last;
            for(let j=1;j<depth;j++) o=Object.create(o);
            let holder={current:o};
            for(let i=0;i<100;i++){
                if(read(o)!==undefined || nested(holder)!==undefined) throw Error('early hit');
                try { invoke(o) } catch(e){ if(!(e instanceof TypeError)) throw e }
            }
            Object.setPrototypeOf(last,{optional(){return this===o}});
            log.push(invoke(o),read(o)===nested(holder));
            Object.setPrototypeOf(last,null);
            log.push(read(o)===undefined);
            Object.defineProperty(last,'optional',{configurable:true,get(){
                hits++; if(this!==o) throw Error('receiver'); return 20+depth;
            }});
            log.push(nested(holder),read(o));
            delete last.optional;
            log.push(read(o)===undefined);
            Object.setPrototypeOf(o,new Proxy({}, {get(t,k){hits++;throw k}}));
            try {read(o)} catch(e){log.push(e)}
            Object.defineProperty(o,'optional',{value:9});
            log.push(read(o));
        }
        function index(o){return o[0]}
        for(let i=0;i<100;i++) index({});
        log.push(index([37]),index(new String('ok')),hits);
        log.join(',')
        "#,
    );
}

const PRIVATE: &str = r#"
    function mix(a,b) { return (a*17 ^ b) | 0 }
    function scan(a) {
        var h=0;
        for(var i=0; i<a.length; i++) h=mix(h,a[i]);
        return h;
    }
    function make(){return [1,2,3]}
    function batch(n) {
        var a=make(), b=make(), alias=a, total=0;
        function add(i){ alias[i]=n+i; total+=alias[i]; }
        for(var i=0;i<3;i++) add(i);
        a.push(n);
        if(a===b || alias!==a) throw 17;
        return total+scan(b)+scan(alias)
    }
    function run(n) {
        var x=0;
        for(var i=0;i<100;i++) x+=batch(n+i);
        return x;
    }
    var first=run(1);
"#;

#[cfg(lumen_jit)]
#[test]
fn private_graph_enters_native_reduction() {
    use std::{
        io::Write,
        process::{Command, Stdio},
    };
    // Nextest remaps the CLI path when it unpacks an archive on another runner.
    let executable = std::env::var_os("NEXTEST_BIN_EXE_lumen")
        .unwrap_or_else(|| env!("CARGO_BIN_EXE_lumen").into());
    let mut command = match std::env::var_os("LUMEN_TEST_RUNNER") {
        Some(runner) => {
            let mut command = Command::new(runner);
            command.arg(executable);
            command
        }
        None => Command::new(executable),
    };
    let mut shell = command
        .args(["--tier=jit", "--tier-threshold=0"])
        .env_remove("LUMEN_JIT_NO_GRAPH")
        .env("LUMEN_JIT_GRAPH_LOG", "1")
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("launch the Lumen CLI for the graph JIT test");
    shell
        .stdin
        .take()
        .unwrap()
        .write_all(PRIVATE.as_bytes())
        .unwrap();
    let output = shell.wait_with_output().unwrap();
    let log = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success()
            && log.contains("[private] reduction")
            && log.contains("[private] result ")
            && !log.contains("[private] result 100000000000004"),
        "{log}"
    );
}

#[test]
fn private_array_aliasing_and_replaced_reducer() {
    compare(&format!(
        "{PRIVATE}{}",
        r#"
        var out=[first,run(-7),run(2147483647)],calls=0;
        var orig=mix;
        mix=function(h,x){calls++;return h-x};
        out.push(run(2),calls);
        mix=orig;
        var push=Array.prototype.push;
        Array.prototype.push=function(v){ calls++; return push.call(this,v+2) };
        var after=run(4);
        Array.prototype.push=push;
        out.push(after,calls,run(5));
        out.join(',')
    "#
    ));
}

#[test]
fn private_edits_do_not_escape_on_fallback() {
    compare(
        r#"
        var calls=0, output=[];
        function Box(x){this.x=x}
        Box.prototype.read=function(){return this.x}
        function batch(n) {
            var b=new Box(n),alias=b;
            function bump(){b.x+=1}
            for(var j=0;j<5;j++) bump();
            if(n===121){ calls++; throw alias.x }
            if(n===130) return alias;
            if(n===135) return -n*0;
            if(n===140) return n*9007199254740991;
            return alias.read()
        }
        function go(n){return batch(n)}
        for(var i=0;i<160;i++) {
            try { var x=go(i);output.push(i===130?x.x:i===135?1/x:x) }
            catch(e){output.push('throw'+e)}
        }
        Object.defineProperty(Box.prototype,'read',{get(){calls++;return function(){return this.x*2}}});
        output.push(go(3));
        Object.defineProperty(Box.prototype,'x',{set(v){calls++;throw v}});
        try {go(7)} catch(e){output.push(e)}
        output.push(calls);
        output.join(',')
    "#,
    );
}

#[test]
fn private_ascii_guards_and_closure_identity() {
    compare(
        r#"
        function compute(n){
            var x='id'+n, a=0;
            function add(v){a+=v}
            if(n===100) x+='😀';
            for(var i=0;i<x.length;i++) add(x.charCodeAt(i));
            if(n===101) return add;
            return a
        }
        function run(n){return compute(n)}
        var out=[],calls=0;
        for(var i=0;i<100;i++) out.push(run(i));
        out.push(run(100),run(101)===run(101));
        String.prototype.charCodeAt=function(i){calls++;if(i===2)throw 'unit';return i};
        try{run(7)}catch(e){out.push(e)}
        out.push(calls);
        out.join(',')
    "#,
    );
}
