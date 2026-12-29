use lumen::Engine;

#[test]
fn make_owned_uint8array_ignores_global_override_and_roundtrips() {
    let mut engine = Engine::new();
    engine
        .eval(
            "globalThis.Uint8Array = function() { throw new Error('boom'); };",
            false,
        )
        .unwrap();
    let data = vec![1u8, 2, 3, 4, 255];
    let ta = engine
        .ctx()
        .make_owned_uint8array(data)
        .ok()
        .expect("make_owned_uint8array failed");
    let out = engine.ctx().typed_array_bytes(&ta).unwrap();
    assert_eq!(out, vec![1, 2, 3, 4, 255]);

    let fast = engine
        .ctx()
        .make_uint8array_fast(&[9u8, 8, 7])
        .ok()
        .expect("make_uint8array_fast failed");
    assert_eq!(engine.ctx().typed_array_bytes(&fast).unwrap(), vec![9, 8, 7]);

    let global = engine.global_this();
    assert!(engine.ctx().set_member(&global, "a", ta).is_ok());
    assert!(engine.ctx().set_member(&global, "b", fast).is_ok());
    let res = engine
        .eval_value(
            "a[0] === 1 && a[4] === 255 && a.byteLength === 5 && a.buffer.byteLength === 5 && b.length === 3 && b[1] === 8 && typeof a.subarray === 'function'",
        )
        .unwrap()
        .ok()
        .expect("eval threw");
    assert!(matches!(res, lumen::embed::Value::Bool(true)));
}
