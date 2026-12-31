use lumen::{bytecode::Tier, Completion, Engine};

fn check(source: &str, expected: &str) {
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(0);
        match engine.eval(source, false).expect("parse") {
            Completion::Value(v) => assert_eq!(v, expected, "{tier:?}"),
            Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
        }
    }
}

#[test]
fn computed_instance_fields_are_complete() {
    check(
        r#"
        let n = 0, k = Symbol("key");
        class C {
            [++n] = ++n;
            static [++n] = new C();
            [k] = () => C;
            [++n] = ++n;
        }
        const x = C[2], y = new C();
        [x[1], x[3], y[1], y[3], x[k].name, x[k]() === C, x[k] !== y[k]].join();
        "#,
        "4,5,6,7,[key],true,true",
    );
}

#[test]
fn a_singleton_gets_its_public_and_private_members() {
    check(
        r#"
        class Registry {
            static instance = new Registry();
            items = ["a"];
            #hidden = 2;
            #double() { return this.#hidden * 2; }
            read() { return this.items.join() + this.#double(); }
        }
        Registry.instance.read();
        "#,
        "a4",
    );
}

#[test]
fn static_blocks_can_construct_a_derived_class() {
    check(
        r#"
        class Base { base = 1; }
        let made;
        class Derived extends Base {
            own = this.base + 1;
            static { made = new Derived(); }
        }
        [made instanceof Derived, made.base, made.own].join();
        "#,
        "true,1,2",
    );
}

#[test]
fn instances_survive_a_later_static_initializer_error() {
    check(
        r#"
        let made;
        try {
            class C {
                value = 3;
                static first = (made = new C());
                static second = (() => { throw new Error("stop"); })();
            }
        } catch (error) {
            made.message = error.message;
        }
        [made.value, new made.constructor().value, made.message].join();
        "#,
        "3,3,stop",
    );
}

#[test]
fn symbol_keyed_function_fields_are_named_after_the_symbol() {
    check(
        r#"
        const named = Symbol("a"), bare = Symbol();
        class C {
            [named] = () => {};
            [bare] = function () {};
            static [named] = () => {};
            #secret = () => {};
            get secret() { return this.#secret.name; }
        }
        const c = new C();
        JSON.stringify([c[named].name, c[bare].name, C[named].name, c.secret]);
        "#,
        r##"["[a]","","[a]","#secret"]"##,
    );
}
