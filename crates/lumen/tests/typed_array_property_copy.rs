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
fn assign_spread_and_rest_copy_elements() {
    check(
        r#"
        const t = new Uint8Array([5, 6]);
        t.extra = 7;
        const { ...rest } = t;
        const { 0: first, ...others } = t;
        JSON.stringify([Object.assign({}, t), { ...t }, rest, first, others]);
        "#,
        r#"[{"0":5,"1":6,"extra":7},{"0":5,"1":6,"extra":7},{"0":5,"1":6,"extra":7},5,{"1":6,"extra":7}]"#,
    );
}

#[test]
fn bigint_and_offset_views_copy_their_own_elements() {
    check(
        r#"
        const buffer = new Uint8Array([1, 2, 3, 4]).buffer;
        const view = { ...new Uint8Array(buffer, 1, 2) };
        const big = Object.assign({}, new BigInt64Array([9n]));
        JSON.stringify(view) + String(big[0]) + typeof big[0];
        "#,
        r#"{"0":2,"1":3}9bigint"#,
    );
}

#[test]
fn descriptors_include_elements() {
    check(
        r#"
        const t = new Uint8Array([5]);
        Object.defineProperty(t, "hidden", { value: 1 });
        JSON.stringify(Object.getOwnPropertyDescriptors(t));
        "#,
        r#"{"0":{"value":5,"writable":true,"enumerable":true,"configurable":true},"hidden":{"value":1,"writable":false,"enumerable":false,"configurable":false}}"#,
    );
}

#[test]
fn elements_removed_during_the_copy_are_skipped() {
    check(
        r#"
        const buffer = new ArrayBuffer(3, { maxByteLength: 3 });
        const source = new Uint8Array(buffer);
        source.set([1, 2, 3]);
        const seen = [];
        const target = { set 0(v) { seen.push("0=" + v); buffer.resize(2); } };
        Object.assign(target, source);
        seen.push(Object.keys(target).join());
        const detached = new Uint8Array(2);
        detached.buffer.transfer();
        seen.push(JSON.stringify({ ...detached }));
        seen.join(" ");
        "#,
        "0=1 0,1 {}",
    );
}
