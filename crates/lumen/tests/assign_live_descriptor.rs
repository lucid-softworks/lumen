use lumen::{bytecode::Tier, Completion, Engine};

fn check(source: &str, expected: &str) {
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(0);
        match engine.eval(source, false).unwrap() {
            Completion::Value(value) => assert_eq!(value, expected, "{tier:?}"),
            Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
        }
    }
}

#[test]
fn source_getter_removes_a_later_own_key() {
    let source = r#"
        let inheritedReads = 0;
        const proto = {get removed() { inheritedReads++; return -1; }};
        const source = {
            __proto__: proto,
            get first() {
                delete this.removed;
                this.extra = 3;
                return 1;
            },
            removed: 2
        };
        const result = Object.assign({}, source);
        [Object.keys(result).join(','), result.first, inheritedReads].join('|')
    "#;
    check(source, "first|1|0");
}

#[test]
fn target_setter_changes_enumerability_of_later_symbol_keys() {
    let source = r#"
        const show = Symbol('show'), hide = Symbol('hide'), late = Symbol('late');
        const source = {start: 0, [hide]: 1};
        Object.defineProperty(source, show, {value: 2, configurable: true});
        const target = {
            set start(value) {
                Object.defineProperty(source, show, {enumerable: true});
                Object.defineProperty(source, hide, {enumerable: false});
                source[late] = value;
            }
        };
        Object.assign(target, source);
        [target[show], Object.hasOwn(target, hide), Object.hasOwn(target, late)].join('|')
    "#;
    check(source, "2|false|false");
}

#[test]
fn visits_indices_then_strings_then_symbols_without_mutation() {
    let source = r#"
        const first = Symbol('s1'), second = Symbol('s2');
        const source = {};
        let visits = '';
        for (const [key, label] of [[first,'P'], ['z','Z'], ['9','9'],
                                    [second,'Q'], ['2','2'], ['a','A']]) {
            Object.defineProperty(source, key, {enumerable: true, get() {
                visits += label;
                return label;
            }});
        }
        const result = Object.assign({}, source);
        [visits, result[first], result[second]].join('|')
    "#;
    check(source, "29ZAPQ|P|Q");
}

#[test]
fn array_getter_shortens_the_source_before_a_later_index() {
    let source = r#"
        const source = [0, 1, 2];
        Object.defineProperty(source, '0', {get() { this.length = 1; return 'first'; }});
        const result = Object.assign({}, source);
        [Object.keys(result).join(','), result[0], source.length].join('|')
    "#;
    check(source, "0|first|1");
}
