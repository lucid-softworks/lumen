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
fn overlapping_streams_and_live_bounds() {
    compare(
        r#"
        let n = 200, a = [];
        for (let i=0; i<256; i++) a.push(i);
        function blend(x,y) {
            let i=0, k=0, s=0;
            for (; i<n; i++) {
                s = y[++k]*0.5 + x[i]*0.25;
                x[i+1] = s;
            }
            return [i,k,s,x[5],x[100]].join(',');
        }
        function sum(x) {
            let total=0;
            for(let i=0;i<x.length;i++) total+=x[i];
            return total;
        }
        let first=blend(a,a);
        n=125;
        [first, blend(a,a), sum(a), Object.getOwnPropertyDescriptor(a,"100").value].join('/');
    "#,
    );
}

#[test]
fn decline_before_any_store_and_preserve_special_values() {
    compare(
        r#"
        function add(a,b,n) {
            for(let i=0;i<=n;i++) a[i]+=b[i]*2;
        }
        let a=[], b=[], hits=0;
        for(let i=0;i<128;i++) { a.push(-0); b.push(-0); }
        b[19]=NaN;
        add(a,b,127);
        let result=[1/a[5],Number.isNaN(a[19])];
        Object.defineProperty(b,45,{get(){hits++;return 3;}});
        delete b[81];
        add(a,b,130);
        let t=new Float64Array(128);
        add(t,b,127);
        [result,hits,a[45],a[81],a.length,t[45],t[81]].join('/');
    "#,
    );
}

#[test]
fn live_numeric_writes_coercion_and_redefinition() {
    compare(
        r#"
        globalThis.counter=0;
        function count(n) {
            let s=0;
            for(let i=0;i<n;i++) {
                s+=counter++ + ++counter + counter-- + --counter;
                counter = counter + 1;
            }
            return s;
        }
        let r=[count(100),counter];
        counter='21';
        r.push(count(3),counter);
        let value=6,hits=0;
        Object.defineProperty(globalThis,'counter',{
            get(){hits++;return value;},set(x){value=x;}
        });
        r.push(count(4),value,hits);
        function make(x) { return function() { x++; return --x + x++; }; }
        let f=make(1), g=make(50);
        for(let i=0;i<50;i++) r.push(f(),g());
        const fixed=2;
        function fail(){fixed++;}
        for(let i=0;i<3;i++) try {fail();} catch(e){r.push(e.name);}
        r.join(',');
    "#,
    );
}

#[test]
fn later_guard_miss_cannot_repeat_earlier_effects() {
    compare(
        r#"
        function copy(a,b,n) {
            for (let i=0;i<n;i++) {
                a[i] += 1;
                b[i] = a[i]*2;
            }
        }
        let a=[], b=[];
        for(let i=0;i<128;i++) {a.push(i); b.push(i);}
        copy(a,b,128);
        b.length=40;
        copy(a,b,128);
        Object.defineProperty(b,57,{value:100,writable:false});
        copy(a,b,128);
        let writes=0;
        let proxy=new Proxy(b,{set(o,k,v){writes++;return Reflect.set(o,k,v);}});
        copy(a,proxy,128);
        [a.join(','),b.join(','),writes].join('/');
    "#,
    );
}

#[test]
fn changing_limit_and_dynamic_coercion_use_normal_execution() {
    compare(
        r#"
        function run(x,n) {
            let s=0;
            for(let i=0;i<n;i++) {
                s+=x[i];
                n=n-1;
            }
            return s;
        }
        function read(x,n) {
            let s=0;
            for(let i=0;i<n;i++) s+=x[i];
            return s;
        }
        let a=[], hits=0;
        for(let i=0;i<100;i++) a.push(i);
        let n={ valueOf(){hits++;return 100;} };
        [run(a,100),read(a,100),read(a,n),hits].join('/');
    "#,
    );
}

#[test]
fn countdown_bitwise_streams_and_large_number_conversions() {
    compare(
        r#"
        function transform(a,b,n) {
            let i=0, j=0, carry=1;
            while (--n >= 0) {
                var x=a[i++]|0;
                carry=(x ^ (carry << 1)) + (b[j]>>>3);
                b[j++]=carry&65535;
            }
            return [n,i,j,carry,b.join(',')];
        }
        function mixed(a,b,n) {
            let s=0;
            for(let i=0;i<n;i++) s+=(a[i]^b[i])+(a[i]>>>b[i]);
            return s;
        }
        let a=[], b=[];
        for (const x of [1,2,NaN,Infinity,-Infinity,2**63,-(2**63),
                         2**63+2048,-(2**63+4096),2**83+2**31,2**85,0.5,-2.5]) {
            a.push(x); b.push(-x);
        }
        [mixed(a,b,a.length),transform(a,b,a.length),transform(a,a,7),
         transform(a,b,0),transform(a,b,3.5)].join('/')
    "#,
    );
}

#[test]
fn changing_array_lengths_and_stack_store_ownership() {
    compare(
        r#"
        function run(o,x) {
            let total=0;
            for(let i=0;i<20;i++) {
                total+=o.items.length;
                o.child.x=x;
            }
            return total;
        }
        let child={x:0}, o={child,items:[1,2,3]};
        let r=[run(o,1)];
        child.x=child;
        o.items.length=1000;
        r.push(run(o,child),child.x===child);
        o.items.length=1;
        r.push(run(o,7),child.x);
        let hits=0;
        o.items={get length(){return ++hits}};
        Object.defineProperty(child,'x',{set(v){hits+=v}});
        r.push(run(o,2),hits);
        r.join('/')
    "#,
    );
}

#[test]
fn discarded_exec_preserves_last_success_and_guarded_index_updates() {
    compare(
        r#"
        const values=['a1','b2','c3','d4','e5'];
        let re=/[ac](\d)/;
        function run() {
            let i=0;
            for(;i<5;i++) re.exec(values[i]);
            return [i,RegExp.lastMatch,RegExp.$1,RegExp.input,re.lastIndex];
        }
        let result=[run()];
        re=/(z)/;
        result.push(run());
        re=/(\d)/g;
        result.push(run());
        let calls=0;
        re=/([abc])/;
        Object.defineProperty(values,3,{get(){calls++;return 'a'}});
        result.push(run(),calls);
        re.exec=function(){calls++};
        result.push(run(),calls);
        result.join('|')
    "#,
    );
}

#[test]
fn discarded_search_sequence_keeps_source_order_and_rechecks_lookups() {
    compare(
        r#"
        let a=['12','a23','xx','xy','zz'], b=['ab','ae','xe','dd','gg'];
        let r=/(\d)/g, s=/(x)/;
        function run(){
            var i;
            for(i=0;i<5;i++){
                a[i].replace(r,'');
                s.exec(b[i]);
                b[i].match(/(a)/g);
            }
            return [i,r.lastIndex,RegExp.lastMatch,RegExp.$1,RegExp.input];
        }
        let out=[];
        for(let i=0;i<15;i++) { r.lastIndex=4; out.push(run()); }
        a[4]='34';
        out.push(run());
        let effects=0;
        Object.defineProperty(b,3,{get(){ effects+=r.lastIndex+1; return 'a' }});
        out.push(run(),effects);
        r[Symbol.replace]=function(str){ effects+=str.length; };
        out.push(run(),effects);
        out.join('|')
    "#,
    );
}

#[test]
fn third_prototype_and_object_truthiness_remain_live() {
    compare(
        r#"
        function read(a) { if(a) return a.m(); return 0; }
        const root={m(){return 1}}, mid=Object.create(root), p=Object.create(mid);
        const a=Object.create(p), b=Object.create(p);
        b.extra=0;
        let out=[];
        for(let i=0;i<50;i++) out.push(read(i%2?a:b));
        mid.m=function(){return 2};
        out.push(read(a),read(b),read(null));
        delete mid.m;
        Object.defineProperty(root,'m',{get(){return function(){return 3}}});
        out.push(read(a),read(b));
        Object.setPrototypeOf(p,{m(){return 4}});
        out.push(read(a),read(b));
        out.join('')
    "#,
    );
}

#[test]
fn primitive_literal_instances_detach_before_any_mutation() {
    compare(
        r#"
        function make() { return [0,1,'shared',true,null,5,6,7,8,9]; }
        let first=make(), second=make(), out=[first===second];
        for(let i=0;i<80;i++){
            let a=make();
            switch(i%8){
                case 0: a[0]=i; break;
                case 1: a.push(11); break;
                case 2: a.pop(); break;
                case 3: delete a[1]; break;
                case 4: a.length=2; break;
                case 5: Object.defineProperty(a,'3',{get(){return i}}); break;
                case 6: a.reverse(); break;
                case 7: Object.freeze(a); break;
            }
            out.push(a.join(),make().join());
        }
        for(let n=0;n<50;n++) first['k'+n]=n;
        first[2]='different';
        second[3]=false;
        out.push(first.k40,second.k40,first.join(),second.join(),make().join());
        out.join('|')
    "#,
    );
}

#[test]
fn warmed_push_respects_prevent_extensions_on_shared_literals() {
    compare(
        r#"
        function make() { return [1, 2]; }
        function append(a, x) { return a.push(x); }
        for (let i = 0; i < 24; ++i) append(make(), i);
        let a = Object.preventExtensions(make());
        let result;
        try { result = append(a, {}); } catch (e) { result = e.name; }
        [result, a.length, 2 in a, make().join()].join('/');
    "#,
    );
}

#[test]
fn discarded_split_rechecks_species() {
    compare(
        r#"
        const separator=/(-)/, list=['a-b','c-d'];
        function run(){
            for(var i=0;i<2;i++) list[i].split(separator);
            return RegExp.$1;
        }
        let out=[], calls=0;
        for(let k=0;k<10;k++) out.push(run());
        Object.defineProperty(RegExp,Symbol.species,{get(){calls++;return RegExp}});
        out.push(run(),calls);
        out.join('|')
    "#,
    );
}

#[test]
fn borrowed_comparisons_and_chains_recheck_values() {
    compare(
        r#"
        function compare(x,y){
            var r=0;
            if(x===null) r|=1;
            if(x!=null) r|=2;
            if(x<y) r|=4;
            if(x>=y) r|=8;
            if(x==y) r|=16;
            if(x!==y) r|=32;
            if(x>0) r|=64;
            if(x<=2) r|=128;
            return r;
        }
        function test(o){
            if(o.child.link==null) return o.run();
            if(o.child.link!==null) return o.child.link.n;
        }
        let child={link:null},o={child,run(){return 9}},out=[];
        for(let n=0;n<200;n++) {compare(n,n+1); test(o)}
        for(let x of [NaN,-0,Infinity,null,undefined,1,"3",true,{valueOf(){return 2}}])
            for(let y of [NaN,1,2,null,"3"]) out.push(compare(x,y));
        child.link={n:5};
        out.push(test(o));
        child.link=null;
        o.run=function(){return 11};
        out.push(test(o));
        let calls=0;
        Object.defineProperty(child,"link",{get(){calls++; return null}});
        out.push(test(o),calls);
        out.join('|')
    "#,
    );
}

#[test]
fn stream_integer_bailout_restores_carry_without_replaying_writes() {
    compare(
        r#"
        function update(a,b,n,c) {
            var i=0,j=0,h,m,p,t;
            while (--n>=0) {
                h=a[i++]&65535;
                m=h+c;
                c=(m<<3)&1023;
                t=b[j]*17;
                p=t+(m<<1);
                b[j++]=(p+c)&2147483647;
            }
            return [h,m,p,t,i,j,n,c,b.join(','),Object.is(t,-0)].join('/');
        }
        let out=[];
        for (let x of [13,-4,-0,NaN,2**32,Infinity,-Infinity,1.25,2**64+4096,1000000000]) {
            let a=[],b=[];
            for(let i=0;i<12;i++){a.push(i*3);b.push(i===7?x:2*i)}
            out.push(update(a,b,12,2),update(b,b,12,3),update(b,a,12,x));
        }
        out.join('|')
    "#,
    );
}

#[test]
fn indexed_exit_restores_expression_stack_and_committed_writes() {
    compare(
        r#"
        function run(a,map,b,n) {
            var x=0, j=-1, k=0;
            for(var i=0;i<n;i++) {
                a[i]=a[i]+1;
                x=a[map[++j]];
                if(x>10) x=x*2;
                else if(x<=2) x=x+3;
                b[k++]=a[i]+x*a[map[i]];
                a[map[i]]=x+1;
            }
            return [i,j,k,x,a.join(),b.join(),a[1.25]].join('/');
        }
        var results=[], calls=0;
        for (let ix of [0, -0, -1, 1.25, NaN, Infinity, 64, 2**40]) {
            let a=[],map=[],b=[];
            for(let i=0;i<64;i++){a.push(i);map.push(63-i);b.push(0);}
            map[22]=ix;
            Object.defineProperty(a,"-1",{get(){calls++;throw 8;}});
            try {results.push(run(a,map,b,64),run(b,map,b,64));}
            catch(e){results.push(e,a.join(),b.join());}
        }
        results.push(calls);
        results.join('|')
    "#,
    );
}

#[test]
fn discarded_calls_preserve_aliased_state_and_named_string_receivers() {
    compare(
        r#"
        var r=/(a)/g, alias=r, s='aba', inputs=['a1','x2','a3','a4'],sep=/(b)/;
        function run() {
            var i;
            for(i=0;i<4;i++){
                r.exec(inputs[i]);
                s.replace(alias,'');
                alias.exec(s);
                s.split(sep);
                /x(\d)/.exec(inputs[i]);
            }
            return [i,r.lastIndex,alias.lastIndex,RegExp.input,RegExp.lastMatch,RegExp.$1];
        }
        var out=[run(),run()];
        alias=/(b)/y;
        s='baa';
        out.push(run(),run());
        inputs[3]='x5';
        out.push(run());
        var calls=0;
        Object.defineProperty(sep,Symbol.split,{get(){calls++;return function(){return []}}});
        out.push(run(),calls);
        function indirect(){
            for(var i=0;i<4;i++) s.match(inputs[i]);
            return RegExp.lastMatch;
        }
        inputs=[/a/,/b/,/a/,/aa/];
        out.push(indirect(),indirect());
        out.join('/')
    "#,
    );
}

#[test]
fn repeated_shared_string_adds_keep_inputs_immutable() {
    compare(
        r#"
        function format(a,b) {return '['+a+b+']'}
        var results=[],a='A',b='B',x='';
        for(var i=0;i<80;i++){
            if(i===35){a='\ud83d';b='\ude03'}
            results.push(format(a,b),format(a,b),format(b,a));
            x+=a;
            if(i%10===0) results.push(x);
        }
        results.join('|')
    "#,
    );
}

#[test]
fn inline_getters_check_each_receiver_and_index_before_commit() {
    compare(
        r#"
        function Inner(a){this.items=a;}
        Inner.prototype.size=function(){return this.items.length;};
        Inner.prototype.at=function(i){return this.items[i];};
        function Outer(inner){this.inner=inner;}
        Outer.prototype.size=function(){return this.inner.size();};
        Outer.prototype.at=function(i){return this.inner.at(i);};
        function show(o){
            var result='';
            for(var i=0;i<o.size();i++) result+=o.at(i);
            return result;
        }
        function read(o,i){return o.at(i);}
        var a=[1,2,3], inner=new Inner(a), o=new Outer(inner), out=[], hits=0;
        for(var i=0;i<80;i++){show(o);read(o,0);}
        out.push(show(o),read(o,{valueOf(){hits++;return 1;}}));
        a.push(4);
        a['1.5']='f';
        out.push(show(o),read(o,1.5),read(o,50));
        Object.defineProperty(a,2,{get(){hits++;return 7;}});
        out.push(show(o),read(o,2));
        Inner.prototype.at=function(i){hits++;return i+5;};
        out.push(show(o),read(o,1));
        Object.defineProperty(o,'inner',{get(){hits++;return inner;}});
        out.push(show(o),hits);
        out.join('|')
    "#,
    );
}

#[test]
fn repeated_stream_reads_observe_aliased_stores() {
    compare(
        r#"
        function transform(x,y,n) {
            var i=0;
            for(;i<n;i++){
                var lo=x[i]&255, hi=x[i]>>>8;
                y[i]=(hi^lo)&65535;
                y[i]=x[i]*2+y[i];
            }
            return y.join();
        }
        var x=[],y=[];
        for(var i=0;i<90;i++){x.push(257*i+1);y.push(i+1000);}
        [transform(x,y,90),transform(x,x,80)].join('|');
    "#,
    );
}

#[test]
fn short_countdowns_check_streams_before_changing_locals() {
    compare(
        r#"
        function convert(x,y,n,i,j,seed){
            var tmp, u, acc=seed;
            while(--n>=0){
                tmp=x[i++]&255;
                u=tmp*3+acc;
                acc=u>>>4;
                y[j++]=u&15;
            }
            return [n,i,j,acc,tmp,u,y.join(',')].join('|');
        }
        let results=[];
        for(let n of [1,2,0,-1,3.5,NaN,4,16]){
            let x=[], y=[];
            for(let i=0;i<12;i++){x.push(i*37);y.push(0);}
            results.push(convert(x,y,n,0,0,1),convert(x,x,n,0,1,3));
            x[0]=-0;
            results.push(convert(x,y,n,-0,0,1),convert(x,y,n,0,0,1.5));
            x[1]=NaN;
            results.push(convert(x,y,n,1,0,1),convert(x,y,n,-1,3,2));
            Object.defineProperty(x,'1',{get(){return 9}});
            results.push(convert(x,y,n,0,0,3));
        }
        results.join('/');
    "#,
    );
}

#[test]
fn field_arithmetic_rechecks_conversions_branches_and_global_lookups() {
    compare(
        r#"
        var mask=3, bias=2;
        function flagged(o){
            return (o.flags&mask)!==0 || o.flags==bias;
        }
        function run(o,x){
            if(o.flags+bias > x) return o.flags*x-o.other;
            return ((o.flags>>>x)^mask)+(o.other|0);
        }
        var obj={flags:21,other:3},out=[],hits=0;
        for(var i=0;i<80;i++){flagged(obj);run(obj,0);}
        for(let f of [NaN, -0, 2**64+4096, 0, Infinity, '1', true, null,
                        {valueOf(){hits++;return 0;}}]){
            obj.flags=f;
            out.push(flagged(obj),run(obj,2),run(obj,NaN));
        }
        mask='2';
        Object.defineProperty(obj,'other',{get(){hits++;return -5;}});
        Object.defineProperty(obj,'flags',{get(){hits++;return 4;}});
        out.push(flagged(obj),run(obj,3),hits);
        out.join('|')
    "#,
    );
}

#[test]
fn adjacent_searches_preserve_state_and_fall_back_before_effects() {
    compare(
        r#"
        var rx=/(a)/g, other=rx, first=["a","ab","aa"], second=["","a","ab"], hits=0;
        function scan() {
            for(var j=0;j<3;j++) rx.exec(first[j]);
            for(j=1;j<3;j++) other.exec(second[j]);
            for(j=0;j<2;j++){ /z/.exec(first[j]); }
            return [j,rx.lastIndex,other.lastIndex,RegExp.lastMatch,RegExp.$1,RegExp.input,hits].join(",");
        }
        for(var n=0;n<80;n++)scan();
        var a=scan();
        first[0]="z";
        var b=scan();
        Object.defineProperty(second,"1",{get:function(){hits++; return rx.lastIndex?"a":"b";}});
        var c=scan();
        other=/b/g;
        [a,b,c,scan()].join("/");
        "#,
    );
}

#[test]
fn field_transfers_respect_aliases_descriptors_and_final_owners() {
    compare(
        r#"
        var src={item:null}, dst={item:null}, hits=0;
        function copy(a,b){ b.item=a.item; return b.item; }
        for(var n=0;n<120;n++){src.item={v:n};copy(src,dst);copy(dst,dst);}
        var a=copy(src,dst).v;
        dst.item={v:1};
        src.item=-0;
        var b=1/copy(src,dst);
        src.item="text";
        var c=copy(src,dst);
        Object.defineProperty(dst,"item",{value:42,writable:false,configurable:true});
        var d=copy(src,dst);
        Object.defineProperty(dst,"item",{set:function(x){hits+=x.length;},get:function(){return hits;}});
        [a,b,c,d,copy(src,dst),hits].join(",");
        "#,
    );
}

#[test]
fn masked_streams_truncate_only_when_every_read_is_bitwise() {
    compare(
        r#"
        function all(x,y,n) {
            var i=0,j=0;
            while(--n>=0) {
                var lo=x[i]&255;
                var hi=x[i++]>>>8;
                y[j++]=(lo+hi)&65535;
            }
        }
        function mixed(x,y,n) {
            var i=0,j=0;
            while(--n>=0) {
                var lo=x[i]&255;
                y[j++]=lo+x[i++];
            }
        }
        var a=[], b=[];
        for(var k=0;k<96;k++){a.push(k*5+0.75);b.push(0);}
        a[16]=-0; a[23]=-1.7; a[63]=1e60; a[91]=NaN;
        all(a,b,96);
        var result=b.join(",");
        mixed(a,b,96);
        result+"/"+b.join(",");
        "#,
    );
}

#[test]
fn string_range_validation_expires_when_an_element_changes() {
    compare(
        r#"
        var words=["one","two","three"], pattern=/o/g, calls=0;
        function matchAll(){
            for(var j=0;j<3;j++) pattern.exec(words[j]);
            return [calls,pattern.lastIndex,RegExp.input].join(",");
        }
        for(var k=0;k<100;k++)matchAll();
        words[1]={toString:function(){calls++;return "oooo";}};
        var first=matchAll();
        words[1]="two";
        var second=matchAll();
        Object.defineProperty(words,"2",{get:function(){calls++;return "four";}});
        [first,second,matchAll()].join("/");
        "#,
    );
}

#[test]
fn borrowed_type_and_identity_comparisons_keep_checked_fallbacks() {
    compare(
        r#"
        function test(x) {
            var result=typeof x === "number" ? 1 : 0;
            if (typeof x != "boolean") result+=2;
            if (typeof x == "string") result+=4;
            if (typeof x === "bigint") result+=8;
            if (typeof x !== "symbol") result+=16;
            return [result,typeof x === "object",typeof x === "function"].join(",");
        }
        function same(a,b){ if(a.x===b.x)return 1;return 0; }
        function diff(a,b){ if(a.x!==b.x)return 1;return 0; }
        function neg(a,b){ if(!(a===b))return 1;return 0; }
        var item={}, a={x:item}, b={x:item}, hits=0, seen=[];
        for(var n=0;n<100;n++){test(n);same(a,b);diff(a,b);neg(a,b);}
        var values=[item,{},null,undefined,NaN,0,-0,42,true,"a",Symbol(),1n,test];
        for(var i=0;i<values.length;i++){
            b.x=values[i];
            seen.push(test(b.x),same(a,b),diff(a,b),neg(a.x,b.x));
        }
        Object.defineProperty(b,"x",{get:function(){hits++;return item;}});
        seen.push(same(a,b),diff(a,b),hits);
        function tdz(){try{return typeof late === "string";}catch(e){return e.name;}let late;}
        seen.push(tdz());
        seen.join("/");
        "#,
    );
}

#[test]
fn repeated_discard_calls_keep_last_index_and_guard_each_callee() {
    compare(
        r#"
        function make() {
            var re=/([a-z])/g, alias=re, s=['abcd','efgh'], trace='';
            function one(){for(var k=0;k<2;k++){re.exec(s[k]);}}
            function two(){for(var k=0;k<1;k++){alias.exec('xyz');}}
            function repeat(){for(var n=0;n<7;n++){one();two();}return n;}
            for(var j=0;j<45;j++) {
                if(j===15) alias=/x/y;
                if(j===20) alias.lastIndex=1;
                if(j===25) s[1]='q';
                if(j===30) two=function(){trace+='!';re.lastIndex=0;};
                if(j===40) Object.defineProperty(s,0,{get:function(){trace+='?';return 'abc';}});
                trace+=[repeat(),re.lastIndex,alias.lastIndex,RegExp.$1,RegExp.input].join('/');
            }
            return trace;
        }
        make();
    "#,
    );
}

#[test]
fn discarded_replace_observes_non_global_last_index_coercion() {
    compare(
        r#"
        var re=/a/, hits=0, text=['aba','bab','ab'];
        function replaceAll() {
            for (var i=0;i<3;i++) text[i].replace(re, 'z');
        }
        for(var k=0;k<80;k++) replaceAll();
        re.lastIndex={valueOf:function(){hits++;return 1;}};
        replaceAll();
        var before=hits;
        re.lastIndex={valueOf:function(){hits++;throw Error('observed');}};
        var message='skipped';
        try{replaceAll();}catch(e){message=e.message;}
        [before,hits,message].join('/');
    "#,
    );
}
