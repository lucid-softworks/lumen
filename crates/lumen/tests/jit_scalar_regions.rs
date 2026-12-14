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
fn local_fields_and_inlined_numbers_preserve_side_exits() {
    compare(
        r#"
        function distance(x,y) {
            const p={x:x,y:y};
            return p.x*p.x+p.y*p.y;
        }
        function arith(a,b) { return (a+b)*(a+b)-a/b; }
        function caller(n) {return distance(n,3) + arith(n,2);}
        function warm() {
            let s=0;
            for(let i=0;i<400;i++) s+=caller(i);
            return s;
        }
        let hits=0, obj={valueOf(){hits++;return 9;}};
        let r=[warm(),caller(obj),hits,caller("3"),caller(-0),caller(NaN)];
        distance=function(x,y){return x-y};
        r.push(caller(15),caller(2));
        r.join('/');
    "#,
    );
}

#[test]
fn live_property_guards_replay_getters_once_per_read() {
    compare(
        r#"
        function dot(v) {return this.x*v.x+this.y*v.y+v.x;}
        function run(o,v) {let t=0;for(let i=0;i<150;i++) t+=o.dot(v); return t;}
        let a={x:2,y:3,dot}, b={x:5,y:6}, hits=0;
        let r=[run(a,b)];
        b.x=7; r.push(a.dot(b));
        Object.defineProperty(b,"x",{get(){return ++hits;}});
        r.push(a.dot(b),hits);
        let p=new Proxy({x:7,y:2},{get(t,k){hits++;return t[k];}});
        r.push(a.dot(p),hits);
        Object.defineProperty(a,"y",{get(){throw "stop";}});
        try{a.dot(b);}catch(e){r.push(e,hits);}
        r.join(',');
    "#,
    );
}

#[test]
fn escaping_objects_identity_and_dead_coercions() {
    compare(
        r#"
        function make(x){let p={x:x,y:x+1};return p;}
        function calc(x,y){
            let unused=x*y;
            let p={x:y+1,y:y-1};
            return p.x*p.y;
        }
        let first=make(1), second=make(1), hits=0;
        first.x=4;
        for(let i=0;i<150;i++) calc(i,4);
        let v=calc({valueOf(){hits++;return 1;}},4);
        let r=[v,hits,first===second,first.x,second.x];
        try{calc(3n,4);}catch(e){r.push(e.name);}
        r.join(',');
    "#,
    );
}

#[test]
fn versions_and_last_uses_keep_distinct_values() {
    compare(
        r#"
        function f(a,b,c,d) {
            let x=a+b;
            let y=c-d;
            let z=x*y;
            x=x*x+z;
            y=z-y*y;
            return x*y+(a+b)*(c-d);
        }
        let out=[];
        for(let i=0;i<300;i++)out.push(f(i,3,4,5));
        out.join(',');
    "#,
    );
}

#[test]
fn warmed_method_handles_aliases_and_late_guard_failures() {
    compare(
        r#"
        function dot(v) { return this.x*v.x + this.y*v.y; }
        function caller(a,b) {return a.dot(b);}
        function drive(a,b) {
            let sum=0;
            for(let i=0;i<500;i++) sum+=caller(a,b);
            return sum;
        }
        let a={x:2,y:3,dot}, b={x:5,y:7}, hits=0;
        let out=[drive(a,b),caller(a,a),caller(a,{x:8,y:9})];
        Object.defineProperty(b,'y',{get(){hits++;return 4;}});
        out.push(caller(a,b),hits);
        Object.defineProperty(a,'x',{get(){hits++;throw 'x';}});
        try {caller(a,b);}catch(e){out.push(e,hits);}
        a.dot=function(v){return v.y+10;};
        out.push(caller(a,b),hits);
        out.join(',');
    "#,
    );
}

#[test]
fn packed_field_transfers_preserve_owners_and_descriptors() {
    compare(
        r#"
        function write(o,v) {o.link=v;return o.link;}
        function set(v) {this.link=v;}
        let o={link:null,set}, a={k:7}, b={k:8}, out=[];
        let values=[a,a,b,null,true,false,void 0,2,-3.25,-0,NaN,Infinity,42n,'str',o];
        for(let i=0;i<400;i++){
            let v=values[i%values.length];
            out.push(Object.is(write(o,v),v));
            o.set(v);
            out.push(Object.is(o.link,v));
        }
        write(o,{x:9});write(o,b);
        let calls=0;
        Object.defineProperty(o,'link',{get(){return a;},set(v){calls++;}});
        out.push(write(o,7)===a,calls);
        Object.defineProperty(o,'link',{value:8,writable:false});
        out.push(write(o,9));
        let p=new Proxy(o,{set(){calls++;return false;}});
        write(p,b);
        out.push(calls,a.k,b.k);
        out.join(',');
    "#,
    );
}

#[test]
fn null_checks_keep_host_exceptions_and_operand_order() {
    compare(
        r#"
        function check(v){return [v==null, null!=v,undefined==v,v!=undefined,v===null].join(',');}
        let values=[null,undefined,false,1,'',Symbol(),{},function(){},$262.IsHTMLDDA];
        let out=[];
        for(let i=0;i<120;i++)out.push(check(values[i%values.length]));
        out.join('/');
    "#,
    );
}

#[test]
fn conditional_branches_borrow_locals_and_consume_temporary_strings_once() {
    compare(
        r#"
        function flags(v) {
            let mask = 0;
            if (v) mask += 1;
            if (!v) mask += 2;
            if (v && true) mask += 4;
            if ((v || false) === v) mask += 8;
            return mask;
        }
        function tdz() {
            try { if (!v) return "skipped"; let v; }
            catch (e) { return e.name; }
        }
        let reads = 0;
        function pick(row) {
            if (!row.label) return "missing";
            let s = row.label || "fallback";
            if (s.slice(1)) s += "!";
            return s;
        }
        let out = [tdz()];
        for (let value of [undefined, null, -0, 0, NaN, 1, -Infinity, true, false,
                           0n, 1n << 100n, Symbol(), {}, $262.IsHTMLDDA,
                           "", "a", "\0", "\ud800", "こんにちは"]) {
            out.push(flags(value));
        }
        for (let label of ["", "x", "xy", "ñΩ", "😀"]) {
            let row = {get label() { reads++; return label; }};
            out.push(pick(row), label, reads);
        }
        out.join("|");
    "#,
    );
}

#[test]
fn final_loads_keep_owners_across_branches_loops_and_exceptions() {
    compare(
        r#"
        function choose(x, y, n) {
            let first = x;
            while (n-- > 0) { let next = x; x = y; y = next; }
            return x === first ? [x, y] : [y, first, x];
        }
        function echo(x) { return x; }
        function observe(x) { return [() => x, echo(x)]; }
        function caught(x) { try { x.fail(x); } catch (_) { return x; } }
        function tdz() { return value; let value; }
        const a = {fail(){throw 1}}, b = {};
        let results = [];
        for (let i = 0; i < 200; i++) {
            let pair = choose(a, b, i);
            let obs = observe(a);
            results.push(pair[0] === a, pair[pair.length-1] === b,
                obs[0]() === obs[1], caught(a) === a,
                echo(123456789012345678901234567890n), echo('s' + i));
            try { tdz(); } catch (e) { results.push(e.name); }
        }
        results.join('/');
    "#,
    );
}

#[test]
fn receiver_survives_nested_calls_reentry_and_non_object_calls() {
    compare(
        r#"
        function read(other) {
            'use strict';
            const before = this;
            const x = this.x;
            const y = other.read ? other.read({}) : 'end';
            return [this === before, x, y, this.x, typeof this].join(':');
        }
        let n = 0, a = {read, get x(){return ++n}}, b = {read, x:42};
        let out = [];
        for (let i = 0; i < 200; i++) out.push(a.read(b));
        for (let value of ['hello', 7, true, 42n, Symbol('a'), null, undefined]) {
            try { out.push(read.call(value,b)); } catch (e) { out.push(e.name); }
        }
        out.push(b.read(a));
        out.join('/');
    "#,
    );
}

#[test]
fn rotating_own_fields_recheck_descriptors_and_slot_positions() {
    compare(
        r#"
        function step(o) { return o.p++; }
        function read(o) { return o.p * 2 + 1; }
        function code(o) { return o.text.charCodeAt(o.p); }
        const a={p:0,text:"abc"}, b={x:9,p:1,text:"def"};
        const c={text:"ghi",x:8,p:2}, d={x:7,y:6,text:"jkl",p:0};
        const rows=[a,b,c,d];
        let sum=0;
        for (let i=0;i<1200;i++) {
            const row=rows[i%4];
            sum+=code(row)+read(row)+step(row);
            row.p%=3;
        }
        let reads=0, writes=0, coercions=0;
        Object.defineProperty(a,"p",{get(){reads++;return 2},set(n){writes+=n}});
        Object.defineProperty(b,"p",{writable:false});
        c.p={valueOf(){coercions++;return 1}};
        delete d.p;
        Object.setPrototypeOf(d,{p:7});
        const result=[sum,code(a),read(a),step(a),step(b),b.p,step(c),c.p,step(d),d.p];
        function strict(o) { "use strict"; return ++o.p; }
        for(let j=0;j<200;j++) strict(rows[2+(j%2)]);
        try { strict(b); } catch(e) { result.push(e.name); }
        result.concat([reads,writes,coercions,a.text,b.x,c.x,d.x,d.y]).join("/")
        "#,
    );
}

#[test]
fn borrowed_boolean_conditions_follow_live_tags_and_getters() {
    compare(
        r#"
        function yes(o) { if (o.on) return 1; return 0; }
        function no(o) { if (!o.on) return 2; return 0; }
        const o={on:true};
        let sum=0, calls=0;
        for(let i=0;i<1000;i++) {
            o.on=i%3===0;
            sum+=yes(o)+no(o);
        }
        const result=[sum];
        for (const v of [true,false,null,undefined,{},0,1,NaN,"","x"]) {
            o.on=v;
            result.push(yes(o),no(o));
        }
        Object.defineProperty(o,"on",{get(){return ++calls===1}});
        result.concat([yes(o),no(o),calls]).join("/")
        "#,
    );
}

#[test]
fn local_replacement_preserves_packed_tags_and_final_owners() {
    compare(
        r#"
        function move(o, arg, take, n) {
            var x, y;
            if (take) x = o.field;
            y = x;
            x = arg;
            for (var i=0; i<n; i++) {
                var next = {saved:x};
                x = next.saved;
                arg = o.field;
            }
            return [y, x, arg, next];
        }
        const sym=Symbol("s"), obj={n:9}, o={field:0};
        const values=[0, -0, NaN, Infinity, -Infinity, undefined, null,
                      false, true, 33n, "xy", sym, obj];
        const out=[];
        for (let j=0; j<1000; j++) {
            const v=values[j%values.length];
            o.field=v;
            const arg=values[(j+1)%values.length];
            const a=move(o,arg,j%3,2);
            if (!Object.is(a[0],j%3?v:undefined) || !Object.is(a[1],arg) ||
                !Object.is(a[2],v) || !Object.is(a[3].saved,arg)) out.push(j);
        }
        out.join(",")
        "#,
    );
}
