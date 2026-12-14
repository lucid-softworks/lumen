use lumen::{bytecode::Tier, Completion, Engine};

#[test]
fn shared_calls_preserve_arguments_receivers_and_unwind_targets() {
    let source = r#"
        function answer(a,b,c,d,e) {
            return this.x + (a||0) + (b||0) + (c||0) + (d||0) + (e||0);
        }
        function plain(a,b,c,d,e) {
            return (a||0) + (b||0) + (c||0) + (d||0) + (e||0);
        }
        function run(o, f) {
            return o.m()+o.m(1)+o.m(1,2)+o.m(1,2,3)+o.m(1,2,3,4)+o.m(1,2,3,4,5)
                +f()+f(1)+f(1,2)+f(1,2,3)+f(1,2,3,4)+f(1,2,3,4,5);
        }
        function callOne(o, x) { return o.m(x); }
        function discard(o, x) { o.m(x); }
        function recover(o, f) {
            let r = 0;
            try { o.m(2); } catch (e) { r += e; }
            try { f(4); } catch (e) { r += e * 10; }
            return r;
        }
        function fail(x) { throw x; }
        const MathWithMethod = {m: Math.sqrt};
        const a = {x:1, m:answer}, b = {x:10, m:answer};
        const arr = []; arr.m = Array.prototype.push;
        for (let i=0; i<400; ++i) {
            if (run(a, plain)!==76 || run(b, plain)!==130) throw 'args';
            if (callOne(a,2)!==3 || callOne(MathWithMethod,9)!==3) throw 'identity';
            discard(arr,i);
            if (recover(a,plain)!==0) throw 'warm';
        }
        a.m = fail;
        if (recover(a,fail)!==42) throw 'throw';
        let calls = 0;
        a.m = function(x){ calls += x; return this.x; };
        discard(a,3);
        if (callOne(a,4)!==1 || calls!==7 || arr.length!==400 || arr[399]!==399) throw 'changed';
        'passed'
    "#;
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        for threshold in [0, 8] {
            let mut engine = Engine::new();
            engine.set_tier(tier);
            engine.set_tier_threshold(threshold);
            match engine.eval(source, false).unwrap() {
                Completion::Value(v) => assert_eq!(v, "passed", "{tier:?}"),
                Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
            }
        }
    }
}

#[test]
fn alternating_stack_bounds_survive_nested_calls_and_throws() {
    // The same call site sees both a small callee and one whose array
    // literal needs most of a pooled frame. Recursion leaves different
    // amounts of the caller's buffer available at the bottom.
    let elements = vec!["token"; 195].join(",");
    let source = format!(
        r#"
        function small(token) {{ return token; }}
        function wide(token) {{
            const a = [{elements}];
            if (token.fail) throw a[194];
            return a[0] === a[194] ? a[0] : null;
        }}
        function nest(n, fn, token) {{
            if (!n) return fn(token);
            const keep = token;
            const result = nest(n-1, fn, token);
            if (result !== keep) throw 'clobbered';
            return result;
        }}
        for (let i=0; i<420; i++) {{
            const token = {{fail:i%17===0}};
            let result;
            try {{ result = nest(i%19, token.fail || i%2 ? wide : small, token); }}
            catch (e) {{ if (e!==token || !token.fail) throw 'unwind'; continue; }}
            if (token.fail || result!==token) throw 'wrong result';
        }}
        'passed'
        "#
    );
    for tier in [Tier::Bytecode, Tier::Jit] {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(0);
        match engine.eval(&source, false).unwrap() {
            Completion::Value(v) => assert_eq!(v, "passed", "{tier:?}"),
            Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
        }
    }
}
