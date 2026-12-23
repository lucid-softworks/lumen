use lumen::{bytecode::Tier, Completion, Engine};

#[test]
fn object_assign_rechecks_each_own_descriptor() {
    let source = r#"
        function same(actual, expected, label) {
            if (!Object.is(actual, expected)) throw new Error(label);
        }

        const gone = Symbol('gone');
        const shown = Symbol('shown');
        const src = {
            __proto__: { deleted: 'inherited' },
            get first() {
                delete this.deleted;
                delete this[gone];
                Object.defineProperty(this, 'hidden', { enumerable: false });
                Object.defineProperty(this, 'shown', { enumerable: true });
                Object.defineProperty(this, shown, { enumerable: true });
                this.added = 8;
                return 1;
            },
            deleted: 2,
            hidden: 3,
            kept: 4,
            [gone]: 5,
        };
        Object.defineProperty(src, 'shown', { value: 6, configurable: true });
        Object.defineProperty(src, shown, { value: 7, configurable: true });

        const out = Object.assign({}, src);
        same(Object.keys(out).join(','), 'first,kept,shown', 'live string keys');
        same(out.first, 1, 'first');
        same(out.kept, 4, 'kept');
        same(out.shown, 6, 'newly enumerable');
        same(Object.hasOwn(out, 'deleted'), false, 'deleted own key');
        same(Object.hasOwn(out, 'hidden'), false, 'newly hidden key');
        same(Object.hasOwn(out, 'added'), false, 'key outside snapshot');
        same(Object.getOwnPropertySymbols(out).length, 1, 'symbol count');
        same(Object.getOwnPropertySymbols(out)[0], shown, 'symbol identity');
        same(out[shown], 7, 'newly enumerable symbol');
        same(Object.hasOwn(out, gone), false, 'deleted symbol');

        const setterSource = { first: 1, deleted: 2 };
        const target = {
            set first(value) {
                delete setterSource.deleted;
                same(value, 1, 'setter value');
            }
        };
        same(Object.assign(target, setterSource), target, 'original target');
        same(Object.hasOwn(target, 'deleted'), false, 'setter deletes next key');
        'passed'
    "#;
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(0);
        match engine.eval(source, false).unwrap() {
            Completion::Value(value) => assert_eq!(value, "passed", "{tier:?}"),
            Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
        }
    }
}
