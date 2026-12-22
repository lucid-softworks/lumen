use lumen_runtime::{Completion, Runtime};

#[test]
fn form_data_entry_methods_validate_argument_count_before_conversion() {
    let mut runtime = Runtime::new();
    let source = r#"
        const form = new FormData();
        form.append("kept", "value");
        let conversions = 0;
        const key = { toString() { conversions++; return "kept"; } };
        for (const [method, args] of [
            ["append", []], ["append", [key]], ["set", []], ["set", [key]],
            ["get", []], ["getAll", []], ["has", []], ["delete", []]
        ]) {
            let error;
            try { form[method](...args); } catch (e) { error = e; }
            if (!(error instanceof TypeError)) throw new Error(method + " accepted too few arguments");
        }
        if (conversions !== 0) throw new Error("converted argument before validating arity");
        if (JSON.stringify([...form]) !== '[["kept","value"]]')
            throw new Error("invalid call changed the entry list");

        // Explicit undefined is still an argument and is converted to a string.
        form.append(undefined, undefined);
        form.set(undefined, "replacement");
        if (!form.has(undefined) || form.get(undefined) !== "replacement" ||
            String(form.getAll(undefined)) !== "replacement")
            throw new Error("explicit undefined was not converted");
        form.delete(undefined);
        if (form.has(undefined)) throw new Error("delete(undefined) did not remove the entry");
        const file = new Blob(["x"]);
        form.append("file", file, "fixture.txt");
        if (form.get("file").name !== "fixture.txt") throw new Error("Blob overload did not work");
    "#;
    if let Completion::Throw { name, message } = runtime.eval(source).expect("source parses") {
        panic!("{name}: {message}");
    }
}
