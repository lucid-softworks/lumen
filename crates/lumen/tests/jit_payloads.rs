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
