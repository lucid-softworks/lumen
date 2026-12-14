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
fn nested_calls_restore_values_and_exception_handlers() {
    compare(
        r#"
        function branch(x, token) {
            try {
                if (x % 17 === 0) throw token;
                if (x % 3 === 0) return token;
                return {value: x + this.bias};
            } catch (e) {
                if (x % 2) throw e;
                return {value: -x};
            }
        }
        function outer(o, x, token) {
            try {
                let r = o.branch(x, token);
                if (x % 13 === 0) throw token;
                return this.bias + r.value;
            } catch (e) { return this.bias - e.value; }
        }
        let a = {bias:5, outer}, b = {bias:9, branch}, total = 0;
        for (let k=0;k<4000;k++) total += a.outer(b,k,{value:k*3});
        total
    "#,
    );
}

#[test]
fn direct_recursion_and_argument_ownership() {
    compare(
        r#"
        function rec(n,o,missing) {
            if (missing !== undefined) throw 'extra';
            if (n === 0) return o;
            return rec(n-1,o);
        }
        function use(f,o) {
            const first=f(5,o);
            return first===o && f(3,o,undefined,{})===o;
        }
        let ok=0;
        for(let n=0;n<500;n++) if(use(rec,{n})) ok++;
        ok
    "#,
    );
}

#[test]
fn own_field_loops_and_chains_observe_mutation() {
    compare(
        r#"
        function sum(o) {
            let n=0;
            for(let i=0;i<80;i++) n+=o.x;
            return n;
        }
        function chain(o){return o.child.x;}
        let o={x:3}, parent={child:o}, total=0, reads=0;
        for(let i=0;i<150;i++) {o.x=i; total+=sum(o)+chain(parent);}
        Object.defineProperty(o,'x',{get(){return ++reads;},configurable:true});
        total+=sum(o)+chain(parent);
        delete o.x;
        Object.setPrototypeOf(o,{x:7});
        total+=sum(o)+chain(parent);
        parent.child={x:parent};
        [total,reads,chain(parent)===parent].join(',')
    "#,
    );
}

#[test]
fn regexp_regions_preserve_last_index_and_getter_count() {
    compare(
        r#"
        var re=/a/g, data=['aa','aa','aa'], reads=0;
        function loop(){for(let j=0;j<3;j++) re.exec(data[j]);}
        function literal(j){ /^aa$/.exec(data[j]); data[j].replace(/a/g,'b'); data[j].match(/aa$/); }
        for(let i=0;i<150;i++){loop();literal(0);}
        re.lastIndex=0;
        Object.defineProperty(data,1,{get(){reads++;return 'aa';}});
        loop();
        let index=re.lastIndex;
        literal(1);
        Object.defineProperty(globalThis,'subjects',{get(){reads++;return data;}});
        function observed(j){ /aa/.exec(subjects[j]); }
        for(let i=0;i<30;i++)observed(1);
        [index,reads,RegExp.lastMatch].join(',')
    "#,
    );
}

#[test]
fn ascii_anchors_sticky_and_vector_boundaries() {
    compare(
        r#"
        let result=[];
        for (let re of [/^ab/,/ab$/, /^ab$/, /^ab/m, /ab$/y, /ab/g, /ab$/m]) {
            for (let n of [0,1,7,8,15,16,17,31,32,33,65]) {
                for(let text of ['x'.repeat(n)+'ab','ab\n','éab','ab\nx']) {
                    re.lastIndex=n;
                    let m=re.exec(text);
                    result.push(m ? m.index : -1,re.lastIndex);
                }
            }
        }
        result.join(',')
    "#,
    );
}

#[test]
fn fast_predicates_keep_coercions_and_instance_overrides() {
    compare(
        r#"
        function C(){}
        let item=new C(), calls=0;
        function check(a,b){
            let score=0;
            if (a===b) score+=1;
            if (a!==b) score+=2;
            if (a==b) score+=4;
            if (a!=b) score+=8;
            if (!a) score+=16;
            if (!(b instanceof C)) score+=32;
            return score;
        }
        let values=[item, C, undefined, null, true, false, 0, 1n, NaN, '', '1',
            {valueOf(){calls++;return 1;}}, Symbol('x')];
        let out=[];
        for(let a of values)for(let b of values)out.push(check(a,b));
        C.prototype={};
        out.push(check(item,item),check(item,new C()));
        Object.defineProperty(C,Symbol.hasInstance,{value(x){calls++;return x===item;}});
        out.push(check(item,item),check(item,new C()),calls);
        out.join(',')
    "#,
    );
}

#[test]
fn dense_element_reads_preserve_holes_and_heap_values() {
    compare(
        r#"
        function local(a,j){return a[j];}
        function stack(b,j){return b.a[j];}
        let item={x:1},sym=Symbol(),reads=0,out=[];
        for(let len of [1,3,8,9,30,256]){
            let a=Array(len),b={a};
            let vals=[item,null,1,undefined,'text',42n,sym,false,NaN];
            for(let i=0;i<len;i++)a[i]=vals[i%vals.length];
            for(let j=0;j<len;j++)out.push(Object.is(local(a,j),vals[j%vals.length]),Object.is(stack(b,j),vals[j%vals.length]));
            delete a[0];
            Object.setPrototypeOf(a,{get 0(){reads++;return item;}});
            out.push(stack(b,-0)===item,local(a,0)===item);
            Object.defineProperty(a,0,{get(){reads++;return sym;}});
            out.push(local(a,0)===sym,stack(b,0)===sym);
        }
        out.push(reads);
        out.join(',')
    "#,
    );
}

#[test]
fn repeated_searches_keep_program_and_position_separate() {
    compare(
        r#"
        let subject='aaabbbccc',patterns=[/(a+)/g,/(b+)/g,/(d+)/g,/(c+)/y],out=[];
        function use(re,s){re.exec(s);}
        for(let k=0;k<500;k++){
            let re=patterns[(k>>2)%4];
            re.lastIndex=[0,0,2,6][k%4];
            use(re,subject);
            out.push(re.lastIndex,RegExp.$1);
        }
        out.join(',')
    "#,
    );
}

#[test]
fn property_update_rechecks_writability_and_value_type() {
    compare(
        r#"
        function next(o){return [o.i++,++o.i,o.i--,--o.i,o.i].join('/');}
        let o={i:5},out=[];
        for(let j=0;j<120;j++)out.push(next(o));
        o.i=1n;out.push(next(o));
        let v=0;
        Object.defineProperty(o,'i',{get(){return v++;},set(n){v=n;},configurable:true});
        out.push(next(o));
        Object.defineProperty(o,'i',{value:9,writable:false});
        out.push(next(o));
        out.join(',')
    "#,
    );
}

#[test]
fn discarded_regexp_loops_keep_the_last_success_and_reset_global_replace() {
    compare(
        r#"
        function exercise() {
            var data = ['x', 'a1,a2', 'zz', 'no'], re = /a(\d)/g, sep = /(,)/;
            function loop() {
                for (var j = 0; j < 4; j++) {
                    data[j].split(sep);
                    data[j].replace(re, '$1');
                    /v(\d)/.exec(data[j]);
                    data[j].match(/q/g);
                }
                return j;
            }
            var out = [];
            for (var round = 0; round < 30; round++) {
                re.lastIndex = 8;
                out.push(loop(), re.lastIndex, RegExp.input, RegExp.lastMatch, RegExp.$1);
            }
            data[1] = 'none';
            out.push(loop(), RegExp.input, RegExp.lastMatch, RegExp.$1);
            data[3] = 'z,z';
            out.push(loop(), RegExp.input, RegExp.lastMatch, RegExp.$1);
            return out.join('|');
        }
        exercise()
        "#,
    );
}

#[test]
fn discarded_regexp_loops_decline_before_observable_operations() {
    compare(
        r#"
        function exercise() {
            var data = ['aa', 'aa', 'aa'], re = /a/g, other = /b/g, log = [];
            function loop() {
                for (var j = 0; j < 3; j++) {
                    re.exec(data[j]);
                    data[j].replace(other, '');
                }
            }
            for (var n = 0; n < 30; n++) loop();
            other = re;
            loop();
            log.push(re.lastIndex);
            other = /b/g;
            Object.defineProperty(data, 2, {get() { log.push(re.lastIndex); return 'ab'; }});
            loop();
            data = ['aa', 'aa', 'aa'];
            other[Symbol.replace] = function(s) { log.push(s, re.lastIndex); };
            loop();
            other = /b/g;
            re.lastIndex = {valueOf() {log.push('index'); return 1;}};
            loop();
            return log.join('|');
        }
        exercise()
        "#,
    );
}

#[test]
fn discarded_regexp_loops_order_stateful_and_independent_matches() {
    compare(
        r#"
        function exercise() {
            var re = /(x)/g, data = ['x', 'x', 'x'], out = [];
            function loop() {
                for (var j = 0; j < 3; j++) {
                    /(a)/.exec(data[j]);
                    re.exec(data[j]);
                    data[j].replace(/(b)/g, '');
                }
            }
            for (var n = 0; n < 40; n++) {
                data[2] = ['ax', 'ab', 'x', 'xb', 'z'][n % 5];
                loop();
                out.push(re.lastIndex, RegExp.input, RegExp.$1);
            }
            return out.join('|');
        }
        exercise()
        "#,
    );
}

#[test]
fn regexp_loop_with_runtime_bound_and_string_method_override() {
    compare(
        r#"
        function exercise() {
            var data = ['a', 'b', 'aa'], re = /(a)/g, calls = 0;
            function run(n) {
                for (var j = 0; j < n; j++) {
                    data[j].replace(re, 'x');
                    /b/.exec(data[j]);
                }
                return [j, RegExp.input, re.lastIndex].join(',');
            }
            var out = [run(1), run(0), run(3), run(1.5)];
            var original = String.prototype.replace;
            String.prototype.replace = function() { calls++; return ''; };
            out.push(run(2), calls);
            String.prototype.replace = original;
            return out.join('|');
        }
        exercise()
        "#,
    );
}

#[test]
fn regexp_spans_follow_rebound_programs_inputs_and_bounds() {
    compare(
        r#"
        function exercise() {
            var data = ['a1a2', 'b3b4', 'none'], re = /a(\d)/g, out = [];
            function scan(n) {
                for (var j = 0; j < n; j++) {
                    data[j].replace(re, '');
                }
                out.push(j, re.lastIndex, RegExp.input, RegExp.lastMatch, RegExp.$1);
            }
            for (var k = 0; k < 12; k++) {
                /seed/.exec('seed');
                scan(3);
                re = /b(\d)/;
                scan(1);
                scan(3);
                re = /b(\d)/g;
                re.lastIndex = 15;
                scan(2);
                data[1] = 'b' + k + 'b7';
                scan(3);
                re = /a(\d)/g;
            }
            return out.join('|');
        }
        exercise()
        "#,
    );
}

#[test]
fn regexp_spans_preserve_unicode_empty_matches_and_stateful_aliases() {
    compare(
        r#"
        function exercise() {
            var data = ['😀x', '😀y', ''], re = /(.)(?=.)/gu, other = re, out = [];
            function scan() {
                for (var j = 0; j < 3; j++) {
                    data[j].match(/(?=(.))/gu);
                    other.exec(data[j]);
                    data[j].replace(re, '');
                }
                out.push(other.lastIndex, re.lastIndex, RegExp.input, RegExp.$1, RegExp.leftContext);
            }
            for (var k = 0; k < 30; k++) {
                other = k % 2 ? re : /x/g;
                scan();
            }
            return out.join('|');
        }
        exercise()
        "#,
    );
}

#[test]
fn integer_case_runs_preserve_order_and_resume_dynamic_tests() {
    compare(
        r#"
        let calls = 0;
        function dynamic() { calls++; return "9"; }
        function pick(x) {
            switch (x) {
                case 9: return 10;
                case 4: case 3: case 5: return 11;
                case 0: return 12;
                case 9: return 13;
                default: return 14;
                case 2147483647: return 15;
                case 2: return 16;
                case 77: return 17;
                case 91: return 18;
                case 100: return 19;
                case dynamic(): return 20;
                case 1.5: return 21;
                case 2147483648: return 22;
                case 101: case 102: case 103: return 23;
            }
        }
        let values = [0, -0, 1, 2, 3, 4, 5, 6, 9, 77, 91, 100, 101, 102, 103,
                      2147483647, 2147483648, -2147483648, 4294967296, 1.5,
                      NaN, Infinity, -Infinity, 9n, "9", Symbol(), null, true,
                      {valueOf(){throw "unexpected coercion"}}];
        let out = "";
        for (let j=0; j<80; j++) {
            for (let i=0; i<values.length; i++) out += pick(values[i]);
        }
        out + ":" + calls
        "#,
    );
}

#[test]
fn string_field_calls_guard_bounds_identity_and_effect_order() {
    compare(
        r#"
        function next() {
            if (this.i < this.s.length) return this.s.charCodeAt(this.i);
            return -1;
        }
        function point(o, i) {
            if (i < o.s.length) return o.s.codePointAt(i);
            return -2;
        }
        function direct(o) { return o.s.charCodeAt(o.i); }
        let o = {i:1, s:"hello", next}, sum = 0, log = "";
        for (let j=0; j<5000; j++) {
            o.i = j%5;
            sum += o.next() + point(o, o.i) + direct(o);
        }
        for (let s of ["ab", "𝄞x", "\ud800", "é", ""]) {
            o.s = s;
            for (let i of [-Infinity, -1, -0.5, -0, 0.5, 1, 2, 3, NaN, Infinity, "1", null, true, undefined]) {
                o.i = i;
                log += [o.next(), point(o, i), direct(o)].join(",") + "/";
            }
        }
        o.i = 0; o.s = "again";
        let original = String.prototype.charCodeAt;
        String.prototype.charCodeAt = function(i){ log += "call"; return i+200; };
        sum += o.next() + direct(o);
        Object.defineProperty(String.prototype, "charCodeAt", {
            configurable:true, get(){ log += "M"; o.i++; return original; }
        });
        sum += o.next() + direct(o);
        Object.defineProperty(String.prototype, "charCodeAt", {
            value:original, configurable:true, writable:true
        });
        let p = {get i(){log += "I";return 1}, get s(){log += "S";return "xyz"}, next};
        sum += p.next() + direct(p);
        o.i = {valueOf(){log += "V";return 1;}};
        sum += o.next();
        o.s = {get length(){log += "L"; return 3},charCodeAt(){throw 42}};
        try { o.next(); } catch (e) { log += e }
        sum + ":" + log
        "#,
    );
}

#[test]
fn string_bounds_keep_branch_values_and_recheck_inlined_methods() {
    compare(
        r#"
        "use strict";
        var read = function() { var k = this.i; return this.s.charCodeAt(k); };
        function loop(o) {
            let n = 0;
            while (o.i < o.s.length) {
                var c = o.read();
                n += c;
                o.i++;
            }
            return n;
        }
        function test(o) { return o.i < o.s.length && o.read(); }
        function past(o) { if (o.i >= o.s.length) return 1; return o.read(); }
        function Obj(s) { this.i = 0; this.s = s; }
        Obj.prototype.read = read;
        let a = new Obj("abcdef"), b = new Obj("xyz"), total = 0;
        function driver(a, b) {
            let n = 0;
            for (let j = 0; j < 800; j++) {
                let o = j%2 === 0 ? a : b;
                o.i = 0;
                n += test(o) + past(o) + loop(o);
            }
            return n;
        }
        for (let j = 0; j < 3; j++) total += driver(a, b);
        let log = "";
        a.i = 0;
        a.read = function(){ log += "X"; return 2; };
        total += loop(a);
        Object.defineProperty(a, "read", {get(){
            log += "M"; return function(){return 5;};
        }});
        for (let i of [-1, -0.5, 0, 1.5, 6, Infinity, NaN, "2", {valueOf(){log+="C";return 1}}]) {
            a.i = i;
            log += [test(a),past(a)].join(",") + "/";
        }
        let wrapped = {get i(){log+="I";return 0},get s(){log+="S";return "𐀀"},read};
        total += test(wrapped) + past(wrapped);
        total + ":" + log
        "#,
    );
}

#[test]
fn direct_method_surplus_arguments_preserve_order_and_unwind() {
    compare(
        r#"
        "use strict";
        function one(x) {
            let local;
            if (x % 53 === 0) throw this.token;
            if (local !== undefined) throw "surplus argument leaked";
            return x + this.delta;
        }
        function rest(x, ...more) { return more[0].value + more[1] + this.delta; }
        function variadic() { return arguments.length + arguments[1].value; }
        function drive(o, x) {
            let step = 0;
            try {
                return o.f(x, {value: ++step}, ++step, o, 7n, "extra") + step;
            } catch (e) {
                if (e !== o.token) throw e;
                return step;
            }
        }
        let o = {f:one, delta:3, token:{}}, sum = 0;
        for (let i = 0; i < 6000; i++) {
            if (i === 2300) o.f = rest;
            if (i === 3200) o.f = variadic;
            if (i === 4400) o.f = one;
            sum += drive(o, i);
        }
        sum
        "#,
    );
}

#[test]
fn consecutive_field_creations_validate_the_entire_run_before_commit() {
    compare(
        r#"
        "use strict";
        function init(o, x) {
            o.a = x; o.b = "ready"; o.c = x; o.d = null;
            if (x) return o.a === o.c;
        }
        function Item(x) {
            this.a = x; this.b = 2; this.c = x;
            if (x === 1) this.other = true;
        }
        let calls = "", sum = 0, proto = {}, token = {};
        for (let i = 0; i < 2500; i++) {
            let o = Object.create(proto);
            sum += init(o, token) + new Item(i).b;
        }
        Object.defineProperty(proto, "c", {set(v) {
            calls += Object.keys(this).join("") + (v === token);
            throw "stop";
        }});
        Object.defineProperty(Item.prototype, "b", {set(v) {
            calls += "B" + this.a + v;
        }});
        let p = Object.create(proto);
        try { init(p, token); } catch (e) { calls += e; }
        let q = new Item(9);
        calls += Object.keys(p).join("") + Object.keys(q).join("");
        let sealed = Object.preventExtensions({});
        try { init(sealed, 4); } catch (e) { calls += e.name; }
        let proxy = new Proxy({}, {set(o,k,v){ calls += k; o[k] = v; return true; }});
        init(proxy, 3);
        function early(o) { o.a = 1; o.b = uninitialized; let uninitialized = 2; }
        let t = {};
        try { early(t); } catch (e) { calls += e.name + t.a; }
        sum + ":" + calls
        "#,
    );
}

#[test]
fn nested_frame_storage_preserves_live_operands_and_exception_boundaries() {
    // The debug interpreter uses native recursion for the reference run.
    let script = r#"
        function descend(n, token, alias) {
            var a = token, b = alias, c = this, d = n + 2;
            if (n === 0) {
                if (token.fail) throw token;
                return token.value;
            }
            return d + this.go(n-1, a, b, c, "unused") + (a === b && c === this);
        }
        function branch(o, token, n) {
            try {
                return token.value + o.go(n, token, token) + o.bias;
            } catch (err) {
                if (err !== token) throw err;
                return token.value + o.bias;
            }
        }
        function drive(o) {
            var total = 0;
            for (var i=0; i<500; i++) {
                var x = {value:i, fail:i%7===0};
                total += branch(o, x, i%5===0 ? 60 : 3);
            }
            return total;
        }
        drive({go:descend, bias:7})
        "#;
    std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(move || compare(script))
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn shared_constructor_and_recursive_methods_restore_the_callers_frame() {
    compare(
        r#"
        function Box(x, next) {
            this.x = x;
            this.inner = next ? new Box(x+1, false) : null;
        }
        function pick(x) {
            if (x < 0) throw this;
            return this.bias + x;
        }
        function add(a,b,c) { return a.x + b + c.x; }
        function walk(o, n) {
            var sum = 0;
            for (var i=0; i<n; i++) {
                try {
                    sum += add(new Box(i,false), o.pick(i%31-1), new Box(i,true).inner);
                } catch (e) {
                    if (e !== o) throw e;
                    sum += o.pick(1);
                }
            }
            return sum;
        }
        walk({pick:pick, bias:9}, 3000)
        "#,
    );
}

#[test]
fn direct_frames_expose_the_caller_on_normal_and_throwing_paths() {
    compare(
        r#"
        function observe(k) {
            var caller = observe.caller;
            if (k % 61 === 0) throw caller;
            return caller === inner ? k : -1;
        }
        function inner(k) { return this.n + observe(k); }
        function outer(o, k) {
            try { return o.inner(k) + k; }
            catch (e) { if (e !== inner) throw e; return -3; }
        }
        var total = 0, o = {n:12, inner:inner};
        for (var k=0; k<5000; k++) total += outer(o, k);
        total
        "#,
    );
}
