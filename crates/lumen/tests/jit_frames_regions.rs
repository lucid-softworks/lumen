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
