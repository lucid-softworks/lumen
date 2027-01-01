use lumen::{bytecode::Tier, Completion, Engine};

/// Private names belong to the class that declares them, in every tier and after inlining.
#[test]
fn private_members_behave_the_same_in_every_tier() {
    let source = r#"
        class Counter {
            #n = 0;
            #log = [];
            static #made = 0;
            constructor() { Counter.#made++; }
            static made() { return Counter.#made; }
            #bump(by) { this.#n += by; return this.#n; }
            get #double() { return this.#n * 2; }
            set #double(v) { this.#n = v / 2; }
            get #readOnly() { return 1; }
            set #writeOnly(v) { this.#log.push(v); }
            run(by) {
                const before = this.#n++;
                const after = ++this.#n;
                this.#n--;
                this.#bump(by);
                this.#double = this.#double + 2;
                this.#writeOnly = before;
                return [before, after, this.#n, this.#log.length].join();
            }
            later() { return () => this.#n; }
            read(other) { return other.#n; }
            writeMethod() { this.#bump = 1; }
            writeReadOnly() { this.#readOnly = 1; }
            readWriteOnly() { return this.#writeOnly; }
            order(log) {
                const at = (x) => (log.push("object"), x);
                at(this).#n = (log.push("value"), 5);
                return log.join();
            }
        }
        // Both classes name their field #n. Inlining one reader into the other must not mix them.
        class Other {
            #n = "other";
            both(counter) { return this.#n + counter.get(); }
        }
        class Getter extends Counter { #n = "getter"; get() { return this.#n; } }
        const fails = (f) => { try { f(); return "ok"; } catch (e) { return e.name; } };
        function main() {
            const c = new Counter(), other = new Other(), getter = new Getter();
            const forged = Object.create(Counter.prototype);
            return [
                c.run(3), c.run(4), c.later()(), c.read(new Counter()), c.order([]), c.later()(),
                other.both(getter), Counter.made() > 0,
                fails(() => c.read({})), fails(() => c.read(null)), fails(() => forged.run(1)),
                fails(() => c.writeMethod()), fails(() => c.writeReadOnly()),
                fails(() => c.readWriteOnly()), Object.keys(c).length,
            ].join(" ");
        }
        const first = main();
        for (let i = 0; i < 3000; i++) if (main() !== first) throw new Error("run " + i + ": " + main());
        first
    "#;
    let expected = "0,2,5,1 5,7,11,2 11 0 object,value 5 othergetter true \
                    TypeError TypeError TypeError TypeError TypeError TypeError 0";
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        match engine.eval(source, false).unwrap() {
            Completion::Value(value) => assert_eq!(value, expected, "{tier:?}"),
            Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
        }
    }
}
