//! Literal storage may be shared with the AST, but concatenating values must not mutate it.
use lumen::{bytecode::Tier, Completion, Engine};

#[test]
fn literal_values_remain_immutable_across_calls_and_snapshot_execution() {
    let source = r#"
        function literal() { return 'original'; }
        function grow() { let s='λ💡'; for(let i=0;i<20;i++) s+='x'; return s; }
        function template() { return `head${'λ'}tail`; }
        for(let call=0;call<100;call++) {
            let a=literal(), b=a; a+=' changed';
            if(a!=='original changed' || b!=='original' || literal()!=='original') throw 'literal mutated';
            if(grow()!=='λ💡'+'x'.repeat(20)) throw 'accumulator mutated';
            let t=template(); t+='!';
            if(template()!=='headλtail') throw 'template mutated';
            let lone='\uD800'; lone+='x';
            if(lone.charCodeAt(0)!==0xD800 || lone.length!==2 || '\uD800'.length!==1) throw 'surrogate mutated';
        }
        'passed'
    "#;
    let snapshot = lumen::compile_snapshot(source).unwrap();
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        for cached in [false, true] {
            let mut engine = Engine::new();
            engine.set_tier(tier);
            engine.set_tier_threshold(0);
            let result = if cached {
                engine.eval_snapshot(&snapshot, false)
            } else {
                engine.eval(source, false)
            }
            .unwrap_or_else(|e| panic!("{}", e.message));
            match result {
                Completion::Value(value) => {
                    assert_eq!(value, "passed", "{tier:?}, cached={cached}")
                }
                Completion::Throw { name, message } => {
                    panic!("{tier:?}, cached={cached}: {name}: {message}")
                }
            }
        }
    }
}

#[test]
fn char_at_retains_units_and_rechecks_the_method_and_operands() {
    let source = r#"
        function read(s, i) { return s.charAt(i); }
        function codes(s, i) { return [s.charCodeAt(i), s.codePointAt(i)]; }
        const original = String.prototype.charAt;
        const all = Array.from({length:128}, (_,i) => String.fromCharCode(i)).join('');
        const kept = [];
        for(let i=0;i<1024;i++) {
            const n = i & 127, ch = read(all, n + 0.75);
            if(ch !== String.fromCharCode(n)) throw 'unit';
            const pair = codes(all,n);
            if(pair[0] !== n || pair[1] !== n) throw 'numeric';
            kept.push(ch);
            let copy = ch; copy += '!';
            if(ch !== read(all,n)) throw 'mutated';
        }
        $262.gc();
        if(kept.join('') !== all.repeat(8)) throw 'retention';
        if(read('x', -0.5) !== 'x' || read('x', NaN) !== 'x') throw 'zero';
        for(const i of [-1, 1, Infinity, -Infinity, 1e30])
            if(read('x', i) !== '') throw 'bounds';
        if(read('λ💡',1) !== '\uD83D' || read('λ💡',2) !== '\uDCA1') throw 'unicode';
        let calls=0;
        if(read('xy', {valueOf(){calls++; return 1}}) !== 'y' || calls !== 1) throw 'coercion';
        String.prototype.charAt = function(i) { return i + 100; };
        if(read(all, 12) !== 112) throw 'override';
        String.prototype.charAt = original;
        if(read(all, 65) !== 'A') throw 'restore';
        'passed'
    "#;
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(0);
        match engine.eval(source, false).unwrap() {
            Completion::Value(v) => assert_eq!(v, "passed", "{tier:?}"),
            Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
        }
    }
}
