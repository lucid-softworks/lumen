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

#[test]
fn custom_event_requires_type_and_exposes_readonly_detail() {
    let result = Runtime::new()
        .eval(
            r#"
            let error;
            try { new CustomEvent(); } catch (e) { error = e; }
            if (!(error instanceof TypeError)) throw Error("missing type should throw");
            if (new CustomEvent(undefined).type !== "undefined") throw Error("explicit undefined is a type");

            const detail = {};
            const event = new CustomEvent("event", { detail });
            const desc = Object.getOwnPropertyDescriptor(CustomEvent.prototype, "detail");
            if (!desc || typeof desc.get !== "function" || desc.set !== undefined ||
                !desc.enumerable || !desc.configurable) throw Error("expected a Web IDL getter");
            if (Object.hasOwn(event, "detail") || Reflect.set(event, "detail", 2) ||
                event.detail !== detail) throw Error("detail should be read-only");
            "#,
        )
        .unwrap();
    if let Completion::Throw { name, message } = result {
        panic!("{name}: {message}");
    }
}
