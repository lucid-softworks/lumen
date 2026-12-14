//! A nested direct call must keep the receiver owner and the active catch table separate.
use lumen::{bytecode::Tier, Completion, Engine};

fn check(source: &str) {
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(0);
        match engine.eval(source, false).unwrap() {
            Completion::Value(s) => assert_eq!(s, "passed", "{tier:?}"),
            Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
        }
    }
}

#[test]
fn nested_constructors_and_catches_restore_the_active_receiver() {
    check(
        r#"
        function Box(x) { this.x=x; if (x%19===0) throw this; }
        function plain() { 'use strict'; return this; }
        function inner(n) {
            'use strict';
            try {
                const box = new Box(n);
                if (plain()!==undefined || box.x!==n) throw 'lost frame';
                if (n%7===0) throw this;
                return this;
            } catch(e) {
                if (e===this) throw e;
                if (e.x!==n) throw 'bad catch';
                return this;
            }
        }
        function outer(other,n) {
            const self=this;
            try {
                if (other.inner(n)!==other) throw 'bad result';
                if (this!==self) throw 'bad receiver';
            } catch(e) {
                if (e!==other || this!==self) throw 'bad unwind';
            }
            return this;
        }
        const a={outer}, b={inner};
        for(let n=0;n<1500;n++) if(a.outer(b,n)!==a) throw 'bad caller';
        'passed'
    "#,
    );
}

#[test]
fn receiver_owners_survive_reentry_replacement_and_throws() {
    check(
        r#"
        function identity() { 'use strict'; return this; }
        function invoke(v) { return v.identity(); }
        String.prototype.identity=Number.prototype.identity=BigInt.prototype.identity=
            Boolean.prototype.identity=Symbol.prototype.identity=identity;
        const values=['abc', 1n, -0, NaN, true, Symbol('sym'), {identity}];
        function detach(n) {
            let self=this;
            delete this.detach;
            if (n%2) throw this;
            return self;
        }
        function once(n) {
            try { return ({detach,n}).detach(n); } catch(e) { return e; }
        }
        for(let n=0;n<1000;n++) {
            const v=values[n%values.length];
            if (!Object.is(v,invoke(v))) throw 'lost primitive';
            const returned=once(n);
            if (returned.n!==n || 'detach' in returned) throw 'lost owner';
        }
        'passed'
    "#,
    );
}
