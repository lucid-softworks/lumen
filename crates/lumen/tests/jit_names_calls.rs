//! The native cache hits and their misses must agree with a fresh interpreter.
use lumen::{bytecode::Tier, Completion, Engine};

fn compare(script: &str) {
    let run = |tier| {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(0);
        match engine.eval(script, false).unwrap() {
            Completion::Value(value) => value,
            Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
        }
    };
    assert_eq!(run(Tier::Interp), run(Tier::Jit));
}

#[test]
fn global_objects_and_bindings_stay_live_across_cache_changes() {
    compare(
        r#"
        let lexical=1, reads=0;
        globalThis.mutableName=1;
        function read(){return [mutableName,lexical].join(':');}
        function invoke(){return mutableName();}
        function strictFn(){'use strict';return this===undefined;}
        const out=[];
        for(let i=0;i<20;i++) read();
        for(const x of [true,null,undefined,2n,'abc',{},-0,NaN,3.5]) {
            lexical=x; mutableName=x; out.push(read());
        }
        mutableName=strictFn;
        for(let i=0;i<50;i++)out.push(invoke());
        globalThis.otherKey=1;
        Object.defineProperty(globalThis,'mutableName',{
            get(){reads++;return strictFn;},configurable:true
        });
        out.push(invoke(),reads);
        delete globalThis.mutableName;
        try{invoke();}catch(e){out.push(e.name);}
        globalThis.mutableName=()=>49;
        out.push(invoke());
        function factory(x){
            function reader(){return x;}
            return [reader,v=>x=v];
        }
        const a=factory(1),b=factory(2);
        for(let i=0;i<30;i++){out.push(a[0](),b[0]());a[1](i);}
        out.join('|')
    "#,
    );
}

#[test]
fn arithmetic_calls_preserve_operands_and_method_lookup_on_misses() {
    compare(
        r#"
        function add(x,y,z){return x+y+z;}
        function sub(x,y,z){return x-y-z;}
        function call(f,x,y,z){return f(x,y,z);}
        function method(x){return this.base*x+this.delta;}
        function invoke(obj,x){return obj.f(x);}
        const a={base:2,delta:1,f:method}, b={other:5,base:4,delta:3,f:method};
        const out=[];
        for(let i=0;i<60;i++)out.push(call(i&1?add:sub,i,2,3),invoke(a,i));
        out.push(invoke(b,2),invoke(a,3),call(add,'a',2,3),call(add,1n,2n,3n));
        let hits=0;
        Object.defineProperty(a,'base',{get(){hits++;return 6;}});
        out.push(invoke(a,2),hits);
        Object.defineProperty(b,'delta',{get(){throw 'getter';}});
        try{invoke(b,2);}catch(e){out.push(e);}
        out.push(call(add,{valueOf(){hits++;return 4;}},2,3),hits);
        try{call(sub,1n,2,3);}catch(e){out.push(e.name);}
        function four(a,b,c,d){return (a+b)*(c-d);}
        function constant(){return 17;}
        function missing(x,y){return x+y;}
        function loop(){
            let n=0;
            for(let i=0;i<10000;i++)n+=four(1,2,3,4)+constant();
            return n;
        }
        out.push(loop(),call(missing,1,2,{}),call(constant,1,2,3));
        out.join('|')
    "#,
    );
}
