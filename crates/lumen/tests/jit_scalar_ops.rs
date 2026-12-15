//! Exercise native scalar templates after warmup, then their coercion/ownership fallbacks.
use lumen::{bytecode::Tier, Completion, Engine};

#[test]
fn scalar_templates_match_interpreter_edges_and_fallbacks() {
    let source = r#"
        function arithmetic(a,b) { return [a+b,a-b,a*b,a/b,-a,+a]; }
        function updates(x) { let a=x++,b=++x,c=x--,d=--x; x++; x--; return [a,b,c,d,x]; }
        function condition(x) { if(x) return 1; return 0; }
        function logical(x) { return [x&&7,x||9,x??11]; }
        function repr(x) {
            if(typeof x==='number' && Object.is(x,-0)) return '-0';
            return typeof x+':'+String(x);
        }
        for(let n=0;n<200;n++) {
            arithmetic(n,3); updates(n); condition(n); logical(n);
        }
        const out=[];
        const numbers=[0,-0,1,-1,1.5,-1.5,NaN,Infinity,-Infinity,Number.MIN_VALUE,Number.MAX_VALUE,9007199254740992];
        for(const a of numbers) {
            for(const b of numbers) out.push(arithmetic(a,b).map(repr).join(','));
            out.push(updates(a).map(repr).join(','));
        }
        for(const a of [undefined,null,false,true,'','0','2',0n,2n,{},[],Symbol('s')]) {
            out.push(condition(a),logical(a).map(repr).join(','));
        }
        out.push(arithmetic('2',3).map(repr).join(','));
        out.push(arithmetic('2','3').map(repr).join(','));
        out.push(arithmetic('\ud83d','\ude00').map(repr).join(','));
        out.push(updates('2').map(repr).join(','));
        out.push(updates(2n).map(repr).join(','));
        let effects=[];
        const a={valueOf(){effects.push('a');return 2;}};
        const b={valueOf(){effects.push('b');return 3;}};
        out.push(arithmetic(a,b).map(repr).join(','),effects.join(''));
        try { arithmetic(Symbol(),1); } catch(e) { out.push(e.name); }
        try { arithmetic(1n,1); } catch(e) { out.push(e.name); }
        try { arithmetic(1n,2n); } catch(e) { out.push(e.name); } // unary + rejects BigInt
        for(let n=0;n<200;n++) {
            out.push(condition({value:n}),logical({value:n})[0]);
        }
        out.join('|')
    "#;
    let mut expected = None;
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(0);
        match engine.eval(source, false).unwrap() {
            Completion::Value(v) => match &expected {
                None => expected = Some(v),
                Some(expected) => assert_eq!(&v, expected, "{tier:?}"),
            },
            Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
        }
    }
}

#[test]
fn local_comparison_branches_keep_string_contents_and_coercions() {
    let source = r#"
        function compare(a, b) {
            let mask = 0;
            if (a === b) mask += 1;
            if (a !== b) mask += 2;
            if (a == b) mask += 4;
            if (a != b) mask += 8;
            return mask;
        }
        function check(a,b,expected) {
            if (compare(a,b) !== expected) throw new Error('wrong comparison');
        }
        const shared = 'shared', same = ('!' + shared).slice(1);
        for (let i = 0; i < 300; ++i) {
            check(shared, shared, 5);
            check(shared, same, 5);
            const obj = {};
            check(obj, obj, 5);
            check(obj, {}, 10);
            check('a', 'long', 10);
            check('cat', 'dog', 10);
            check('🙂', '😀', 10);
            check('1', 1, 6);
            check(0, -0, 5);
            check(NaN, NaN, 10);
        }
        let calls = 0;
        check('7', {valueOf() { ++calls; return 7; }}, 6);
        if (calls !== 2 || void 0 !== undefined || void (calls++) !== undefined || calls !== 3)
            throw new Error('side effects');
        function tdz(a) { if (a === b) return true; let b; }
        try { tdz(shared); throw new Error('missing TDZ'); }
        catch (e) { if (!(e instanceof ReferenceError)) throw e; }
        'passed'
    "#;
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(0);
        let result = engine.eval(source, false).unwrap();
        assert!(
            matches!(result, Completion::Value(ref v) if v == "passed"),
            "{tier:?}"
        );
    }
}

#[test]
fn repeated_predicates_keep_their_own_caches_and_fallback_locations() {
    let source = r#"
        function A() {}
        function B() {}
        function probe(x,y) {
            let mask=0;
            if (x instanceof A) mask+=1;
            if (!(x instanceof B)) mask+=2;
            if (x == y) mask+=4;
            if (x !== y) mask+=8;
            if (x && !y) mask+=16;
            if (x || y) mask+=32;
            return [mask,x===y,x!=y,x instanceof B].join(',');
        }
        const a=new A(), b=new B(), out=[];
        for(let i=0;i<300;i++) {
            probe(a,a); probe(b,a); probe(null,undefined);
        }
        for(const x of [a,b,'',false,NaN,1n,undefined,'abc']) {
            for(const y of [a,b,null,'abc',0,1]) out.push(probe(x,y));
        }
        B.prototype=A.prototype;
        out.push(probe(b,b),probe(a,b));
        let calls=0;
        Object.defineProperty(B,Symbol.hasInstance,{value(x){calls++;return x===b;}});
        out.push(probe(a,b),probe(b,a),calls);
        try { probe({valueOf(){throw 'coercion'}},1); } catch(e) { out.push(e); }
        out.join('|')
    "#;
    let mut expected = None;
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(0);
        match engine.eval(source, false).unwrap() {
            Completion::Value(v) => match &expected {
                None => expected = Some(v),
                Some(expected) => assert_eq!(&v, expected, "{tier:?}"),
            },
            Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
        }
    }
}

#[test]
fn conditional_updates_forward_pending_writes_and_replay_failed_guards_once() {
    let source = r#"
        let log = [];
        function event(s) { log.push(s.x, s.y, s.z); }
        function advance(s) {
            if (++s.x === 50) event(s);
            s.y = (s.x ^ s.y) + 1;
            if (--s.z < 0) event(s);
            s.x = s.y + s.x;
            if (s.x >= 1e7) throw 'overflow';
        }
        const s = {x: 1, y: 2, z: 3};
        for (let i = 0; i < 1000; ++i) {
            s.x = i % 57;
            s.y = i * 13;
            s.z = i % 17;
            advance(s);
            if (s.x !== (i % 57 + 1) + ((i % 57 + 1 ^ i * 13) + 1)) throw i;
        }
        s.x = 1e8;
        try { advance(s); } catch (e) { log.push(e, s.x, s.y, s.z); }
        s.y = 3;
        s.x = {valueOf() { log.push('coerce'); return 49; }};
        let z = 0;
        Object.defineProperty(s, 'z', {
            get() { log.push('read', s.x, s.y); return z; },
            set(v) { log.push('write', v); z = v; }
        });
        advance(s);
        log.push(s.x, s.y, z);
        log.join('|')
    "#;
    let mut expected = None;
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(0);
        match engine.eval(source, false).unwrap() {
            Completion::Value(v) => match &expected {
                None => expected = Some(v),
                Some(expected) => assert_eq!(&v, expected, "{tier:?}"),
            },
            Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
        }
    }
}
