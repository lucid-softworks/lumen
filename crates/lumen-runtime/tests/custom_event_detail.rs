use lumen_runtime::{Completion, Runtime};

#[test]
fn custom_event_defaults_undefined_detail_to_null() {
    let result = Runtime::new()
        .eval(
            r#"
            const same = (init, expected) => {
                const { detail } = new CustomEvent("event", init);
                if (!Object.is(detail, expected)) throw Error(`${String(detail)} !== ${String(expected)}`);
            };
            for (const init of [undefined, null, {}, { detail: undefined }, { detail: null }]) same(init, null);
            for (const detail of [false, 0, "", NaN]) same({ detail }, detail);
            same(Object.create({ detail: 7 }), 7);

            let error;
            try { new CustomEvent("event", 5); } catch (e) { error = e; }
            if (!(error instanceof TypeError)) throw Error("a primitive init should be rejected");
            "#,
        )
        .unwrap();
    if let Completion::Throw { name, message } = result {
        panic!("{name}: {message}");
    }
}
