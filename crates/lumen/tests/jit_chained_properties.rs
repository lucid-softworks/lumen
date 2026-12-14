use lumen::{bytecode::Tier, Completion, Engine};

#[test]
fn chained_lengths_and_conditional_constructor_fields() {
    let source = r#"
        function lengthOf(o) { return o.text.length; }
        function Item(text, extra) {
            this.text = text; this.a = 1; this.b = 2;
            if (extra) { this.c = 3; this.d = 4; }
        }
        for (let i = 0; i < 500; i++) {
            const item = new Item('hello', i % 2);
            if (lengthOf(item) !== 5 || ('d' in item) !== !!(i % 2)) throw 'warm';
        }
        let calls = 0;
        Object.defineProperty(Item.prototype, 'c', {set(v) { calls += v; }});
        const item = new Item('a😀é', true);
        const temporary = {get text() { return 'x' + calls; }};
        const out = [calls, Object.hasOwn(item,'c'), item.d, lengthOf(item),
                     lengthOf(temporary), lengthOf({text:''}), lengthOf({text:[1,2,3]})];
        try { lengthOf({text:null}); } catch (e) { out.push(e instanceof TypeError); }
        out.join('/')
    "#;
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(0);
        match engine.eval(source, false).unwrap() {
            Completion::Value(v) => assert_eq!(v, "3/false/4/4/2/0/3/true", "{tier:?}"),
            Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
        }
    }
}

#[test]
fn conditional_initializer_rechecks_live_values_and_preserves_effect_order() {
    let source = r#"
        let log = '';
        function Pair(config, value) {
            this.first = value;
            this.second = value;
            if (config.extra !== null) this.last = config.extra;
        }
        function make(config, value) { return new Pair(config, value); }
        const config = {extra:null}, value = {};
        for (let i = 0; i < 500; i++) {
            const pair = make(config, value);
            if (pair.first !== value || pair.second !== value || 'last' in pair) throw 'warm';
        }
        config.extra = value;
        if (make(config, value).last !== value) throw 'changed';
        config.extra = null;
        if ('last' in make(config, value)) throw 'stale';
        const proxy = new Proxy(config, {get(o,k){ log += 'p'; return o[k]; }});
        make(proxy, value);
        Object.defineProperty(config, 'extra', {get(){ log += 'g'; return value; }});
        if (make(config, value).last !== value) throw 'accessor';
        Object.defineProperty(Pair.prototype, 'first', {set(v) {
            if (v !== value) throw 'owner';
            log += 's';
        }});
        make(config, value);
        let caught = false;
        try { make(null, value); } catch (err) { caught = err instanceof TypeError; }
        if (!caught) throw 'missing exception';
        log
    "#;
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(0);
        match engine.eval(source, false).unwrap() {
            Completion::Value(v) => assert_eq!(v, "pggsggs", "{tier:?}"),
            Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
        }
    }
}

#[test]
fn property_reads_preserve_owners_and_retry_before_evaluating_arguments() {
    let source = r#"
        function fields(o) { return [o.first, o.second, o.third, o.fourth]; }
        function invoke(o, argument) { return o.method(argument()); }
        function original(x) { return this.first === x; }
        const proto = {method: original};
        const o = Object.create(proto);
        const symbol = Symbol('key'), child = {};
        const values = [child, 'abc', symbol, undefined, false, true, null,
                        -0, NaN, 3.25, 9007199254740993n];
        o.first = child; o.second = 2; o.third = 'abc'; o.fourth = symbol;
        function arg() { return child; }
        for (let i = 0; i < 500; ++i) {
            if (!invoke(o, arg) || fields(o)[3] !== symbol) throw 'warm';
        }
        for (const v of values) {
            o.first = o.second = o.third = o.fourth = v;
            const row = fields(o);
            for (let i = 0; i < 4; ++i) if (!Object.is(row[i], v)) throw 'tag';
        }
        let log = '';
        function next() { log += 'a'; return 42; }
        proto.method = 1n;
        try { invoke(o, next); } catch (err) { if (err instanceof TypeError) log += 't'; }
        Object.defineProperty(proto, 'method', {get() {
            log += 'g';
            return function(x) { if (this === o && x === 42) log += 'm'; };
        }});
        invoke(o, next);
        Object.defineProperty(o, 'second', {get() { log += 's'; return child; }});
        if (fields(o)[1] !== child) throw 'stale';
        log
    "#;
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        for threshold in [0, 8] {
            let mut engine = Engine::new();
            engine.set_tier(tier);
            engine.set_tier_threshold(threshold);
            match engine.eval(source, false).unwrap() {
                Completion::Value(v) => assert_eq!(v, "atgams", "{tier:?}"),
                Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
            }
        }
    }
}
