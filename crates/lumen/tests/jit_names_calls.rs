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

#[test]
fn numeric_object_arguments_keep_owners_and_fall_back_before_effects() {
    compare(
        r#"
        function dot(p) { return this.x*p.x+this.y*p.y; }
        function blend(a,b,w) { return (1-w)*a.x+w*b.x; }
        function sum(a,b,c,d) { return a.x+b.y+c.x+d.y; }
        function mixed(a) { return a.x+a; }
        function run() {
            const a={x:2,y:3,dot}, b={x:4,y:5}, c={x:6,y:7}, d={x:8,y:9};
            let t=0, hits=0, out=[];
            for(let i=0;i<400;i++) {
                t+=a.dot(b)+blend(a,b,.5)+sum(a,b,c,d);
            }
            out.push(t,a.dot(a),sum(a,b,c,a),sum(a,a,a,a),blend(b,b,.25));
            sum.x=3; sum.y=5;
            out.push(sum(sum,b,c,d),sum(a,b,c,sum),a.dot({x:7,y:9}));
            let m={x:3,valueOf(){hits++;return 4;}};
            for(let i=0;i<100;i++) t+=mixed(m);
            out.push(t,hits);
            Object.defineProperty(b,'x',{get(){hits++;b.y=11;return 8;}});
            out.push(a.dot(b),hits,b.y);
            Object.defineProperty(c,'x',{get(){hits++;throw 'stop';}});
            try { sum(a,b,c,d); } catch(e) { out.push(e,hits); }
            let p=new Proxy(d,{get(o,k){hits++;return o[k];}});
            out.push(a.dot(p),hits,a.x,b.y,d.y);
            return out.join('|');
        }
        run();
    "#,
    );
}

#[test]
fn compound_add_uses_saved_operand_and_checks_the_live_descriptor() {
    compare(
        r#"
        function add(o, rhs) { 'use strict'; o.x += rhs(o); }
        function one() { return 1; }
        const o={x:0}, out=[];
        for(let i=0;i<500;i++) add(o,one);
        let calls=0;
        add(o, t=>{calls++; t.x=90; return 2;});
        out.push(o.x,calls);
        add(o, t=>{t.x=t;return -1;});
        out.push(o.x);
        add(o, t=>{t.x={};return 2;});
        out.push(o.x);
        add(o, t=>{delete t.x;return 1;});
        out.push(o.x);
        add(o, t=>{
            Object.defineProperty(t,'x',{set(v){out.push(v);},configurable:true});
            return 4;
        });
        const u={x:-0};
        add(u,()=>-0);
        out.push(Object.is(u.x,-0));
        u.x=Infinity;
        add(u,()=>-Infinity);
        out.push(Number.isNaN(u.x));
        u.x=5;
        add(u,()=>({valueOf(){calls++;return 3;}}));
        out.push(u.x,calls);
        add(u,()=>'a');
        add(u,()=>'b');
        out.push(u.x);
        u.x=1n;add(u,()=>2n);
        try{add(u,one);}catch(e){out.push(e.name,u.x);}
        u.x=3;
        try{add(u,t=>{Object.freeze(t);return 2;});}catch(e){out.push(e.name,u.x);}
        out.join('|')
    "#,
    );
}

#[test]
fn constructor_fields_preserve_repeated_arguments_defaults_and_prototype_changes() {
    compare(
        r#"
        function Row(key, value) {
            this.key = key;
            this.previous = value;
            this.active = true;
            this.current = value;
            this.label = key ? key : "missing";
            this.next = null;
        }
        function Forward() { this.init.apply(this,arguments); }
        Forward.prototype.init = Row;
        function create(F, k, v) { return new F(k, v, {unused:1}); }
        const out=[];
        for (const F of [Row, Forward]) {
            const token={id:42};
            for (let i=0;i<500;i++) {
                const r=create(F,i,token);
                if (r.previous!==token || r.current!==token) throw Error("lost argument");
            }
            for (const k of [false, 0, -0, NaN, "", null, undefined, 12, token]) {
                const r=create(F,k,token);
                out.push(Object.keys(r),Object.is(r.key,k),r.label,r.active,r.next,
                         r.previous===r.current,r.current===token);
            }
            const empty=new F();
            out.push(empty.label,empty.key,empty.previous,empty.current);
            const old=F.prototype;
            F.prototype=Object.create(old, {
                active:{set(x){out.push(x,this.previous===token, Object.keys(this));}}
            });
            const r=create(F,"changed",token);
            out.push(Object.keys(r),r.previous===r.current);
            F.prototype=old;
            Object.defineProperty(old,"next",{set(x){throw "setter";},configurable:true});
            try {create(F,0,token);} catch(e){out.push(e);}
            delete old.next;
            out.push(create(F,9,token).label);
        }
        Forward.prototype.init=function(x){this.key=x;this.next="changed";};
        out.push(create(Forward,42,{}).next);
        out.join("|")
    "#,
    );
}

#[test]
fn constructor_fields_respect_default_order_and_observable_stores() {
    compare(
        r#"
        function Defaults(x,y){if(!x)x=7;this.y=y;this.x=x;this.copy=x;this.first=y;}
        function Repeat(x,y){this.x=x;this.x=y;this.ok=true;}
        function Strict(x,y){'use strict';this.x=x;this.y=4;}
        function run(F,x,y){return new F(x,y);}
        const out=[];
        for(const F of [Defaults,Repeat,Strict]){
            for(let i=0;i<500;i++)run(F,i,i+1);
            for(const x of [0,1,0n,{},'',false,undefined]){
                const r=run(F,x,"test");
                out.push(Object.keys(r),String(r.x),r.y,r.copy===r.x,r.first);
            }
            Object.defineProperty(F.prototype,"y",{writable:false,value:19});
            try{const r=run(F,0,"y");out.push(r.x,r.y);}catch(e){out.push(e.name);}
        }
        out.join("|")
    "#,
    );
}

#[test]
fn zero_slot_readers_keep_live_bindings_and_observable_misses() {
    compare(
        r#"
        function make(value) {
            return {read: function(){return value;}, write: x => value = x};
        }
        function call(f) { return f(); }
        function method(o) { return o.read(); }
        const a=make(1), b=make('b'), out=[];
        function globalRead() { return dynamicValue; }
        globalThis.dynamicValue = 2;
        for (let i=0; i<400; i++) {
            a.write(i);
            if(method(a)!==i || call(b.read)!=='b' || call(globalRead)!==2) throw 'stale';
        }
        for(const x of [a, a.read, b, null, undefined, 'new', 1n, Symbol()]) {
            a.write(x);
            out.push(method(a)===x, call(a.read)===x);
        }
        let hits=0;
        Object.defineProperty(globalThis,'dynamicValue',{
            configurable:true,
            get:function getter(){ hits++; return getter.caller===globalRead; }
        });
        out.push(call(globalRead),hits);
        delete globalThis.dynamicValue;
        try {call(globalRead);} catch(e) {out.push(e.name);}
        function tdz() {return later;}
        try {call(tdz);} catch(e) {out.push(e.name);}
        let later=71;
        out.push(call(tdz));
        out.join('|')
    "#,
    );
}

#[test]
fn outer_name_reads_follow_shadowing_reallocation_and_receiver_changes() {
    compare(
        r#"
        const make = Function(`
            var value = 1, fn = function(){'use strict'; return this === undefined;};
            function inner() {
                eval("var local=3");
                return [
                    function read(n) { return [value, fn(), n]; },
                    function set(x) { value=x; }
                ];
            }
            return inner();
        `);
        const a=make(), b=make(), out=[];
        for(let i=0;i<600;i++) {
            a[1](i);
            const x=a[0](7), y=b[0](9);
            if(x[0]!==i || !x[1] || x[2]!==7 || y[0]!==1 || !y[1]) throw 'stale';
        }
        for(const x of [a, 'owned', 1n, null, Symbol('key'), false, undefined]) {
            b[1](x);
            out.push(b[0](1)[0]===x);
        }
        const change=Function(`
            var outer=11;
            return function() {
                function read() {return outer;}
                for(let i=0; i<400; i++) if(read()!==11) throw 'before';
                eval("var outer=37");
                return read();
            }
        `)();
        out.push(change());
        out.join('|')
    "#,
    );
}

#[test]
fn fresh_nested_layouts_follow_live_values_and_reentrant_getters() {
    compare(
        r#"
        let callbacks = [], reads = 0, calls = 0;
        globalThis.dispatch = function(x) {
            'use strict';
            if (this !== undefined) throw 'receiver';
            calls++;
            return x;
        };
        function factory(value) {
            return function middle(offset) {
                function read() { return [dispatch(value), offset]; }
                return [read, x => { value = x; }];
            };
        }
        for (let i = 0; i < 32; i++) callbacks.push(factory(i)(i + 1));
        const original = dispatch;
        let sum = 0;
        function drive() {
            for (let i = 0; i < 512; i++) {
                const [read, set] = callbacks[i % 32];
                set({i});
                const pair = read();
                sum += pair[0].i + pair[1];
                if (i % 71 === 0) $262.gc();
            }
        }
        drive();
        Object.defineProperty(globalThis, 'dispatch', {
            configurable: true,
            get() {
                reads++;
                callbacks[reads % 32][1]({i: -reads});
                return original;
            }
        });
        drive();
        delete globalThis.dispatch;
        let missing = false;
        try { callbacks[0][0](); } catch (e) { missing = e instanceof ReferenceError; }
        [sum, reads, calls, missing].join(',');
        "#,
    );
}

#[test]
fn exact_ancestors_observe_shadowing_reassignment_and_fresh_children() {
    compare(
        r#"
        const make = Function(`
            return function make(value) {
                eval("var x=value");
                return function() {
                    eval("var first=1");
                    return function() {
                        eval("var second=1");
                        const read = (function() {
                            eval("var third=1");
                            return function(){return x()};
                        })();
                        for(let i=0;i<250;i++) if(read()!==value()) throw 'before';
                        eval("var x=function(){return 43;}");
                        if(read()!==43)throw 'shadow';
                        x=value;
                        return read;
                    }();
                }();
            }
        `)();
        const a=make(()=>2), b=make(()=>3);
        for(let i=0;i<250;i++){
            if(a()!==2||b()!==3) throw 'after';
            if(i%50===0)$262.gc();
        }
        'passed'
        "#,
    );
}

#[test]
fn numeric_predicates_recheck_slots_types_and_owners() {
    compare(
        r#"
        function eq(o){return o.kind===7}
        function less(o,x){return o.kind < x}
        function ne(x,y){return x!==y}
        function scaled(x,y){return x+1>=y*2}
        function pair(a,b){return a.kind===b.kind}
        function loose(x){return x==10}
        let calls=0, rows=[];
        for(let i=0;i<32;i++) {
            const o={kind:i%8};
            o["extra"+i]=i;
            rows.push(o);
        }
        const getter={get kind(){calls++;return 7}};
        const proxy=new Proxy({kind:7},{get(t,k){calls++;return t[k]}});
        const vals=[...rows,getter,proxy,{kine:0,kind:7},Object.create({kind:7}),
            {kind:NaN},{kind:"7"},{kind:7n},{kind:null},{kind:true},{kind:-0},
            {kind:undefined},{kind:{valueOf(){calls++;return 7}}}];
        let sum=0;
        for(let i=0;i<1500;i++) {
            const a=vals[i%vals.length], b=vals[(i*13)%vals.length];
            sum=(sum*31+eq(a)+less(a,9)*2+ne(i%2,i%3)*4+scaled(i,6)*8+
                pair(a,b)*16+loose(i%11)*32+pair(a,a)*64)|0;
        }
        for(const x of [NaN,-0,10,Infinity,undefined,false,null,"10",10n]) {
            if(ne(x,x)!==(x!==x)||loose(x)!==(x==10))throw "bad comparison";
        }
        [sum,calls].join()
        "#,
    );
}
