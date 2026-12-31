//! Static and dynamic imports share the host-defined module source object.
use lumen::{bytecode::Tier, Completion, Engine};

#[test]
fn host_module_source_imports_share_identity_and_prototype() {
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(0);
        let result = engine
            .eval_module(
                "import source staticSource from '<module source>'; globalThis.staticSource = staticSource;",
                "/source.js",
                |specifier, _| (specifier == "./ordinary.js").then(|| ("/ordinary.js".into(), "globalThis.didEvaluate = true; export default 1;".into())),
            )
            .unwrap();
        assert!(
            matches!(result, Completion::Value(_)),
            "{tier:?}: static import failed"
        );
        let source = r#"
            var outcome = 'pending';
            async function check() {
                let conversions = 0;
                const one = await import.source({toString() { conversions++; return '<module source>'; }});
                const two = await import.source('<module source>');
                if (conversions !== 1 || one !== two || one !== staticSource) throw Error('identity');
                const proto = Object.getPrototypeOf(one);
                if (proto === null || Object.getPrototypeOf(proto) !== $262.AbstractModuleSource.prototype) throw Error('prototype chain');
                if (!(one instanceof $262.AbstractModuleSource)) throw Error('instance');
                const sentinel = {};
                let caught = false;
                try { await import.source({toString() { throw sentinel; }}); }
                catch(e) { caught = e === sentinel; }
                if (!caught) throw Error('specifier rejection');
                caught = false;
                try { await import.source('./ordinary.js'); }
                catch(e) { caught = e instanceof SyntaxError; }
                if (!caught || globalThis.didEvaluate) throw Error('source text module was not rejected');
            }
            check().then(() => { outcome = 'passed'; }, e => { outcome = String(e); });
        "#;
        assert!(
            matches!(engine.eval(source, false).unwrap(), Completion::Value(_)),
            "{tier:?}"
        );
        match engine.eval("outcome", false).unwrap() {
            Completion::Value(value) => assert_eq!(value, "passed", "{tier:?}"),
            Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
        }
    }
}
