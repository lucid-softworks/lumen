use lumen_runtime::{Completion, Runtime};

#[test]
fn form_data_rejects_invalid_form_argument() {
    let source = r#"
        if (FormData.length !== 0) {
            throw Error(`expected FormData.length === 0, got ${FormData.length}`);
        }
        // Valid calls: no argument or explicit undefined.
        if ([...new FormData().entries()].length !== 0) {
            throw Error('new FormData() should be empty');
        }
        if ([...new FormData(undefined).entries()].length !== 0) {
            throw Error('new FormData(undefined) should be empty');
        }

        // Invalid form arguments must throw TypeError.
        for (const bad of [{ nodeName: 'FORM' }, null, {}, 'form', 123]) {
            let threw = false;
            try {
                new FormData(bad);
            } catch (e) {
                threw = e instanceof TypeError;
            }
            if (!threw) {
                throw Error(`expected TypeError for new FormData(${JSON.stringify(bad)})`);
            }
        }
    "#;
    if let Completion::Throw { name, message } = Runtime::new().eval(source).unwrap() {
        panic!("{name}: {message}");
    }
}
