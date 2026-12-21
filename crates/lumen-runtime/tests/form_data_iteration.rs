use lumen_runtime::{Completion, Runtime};

#[test]
fn form_data_iteration_tracks_mutations() {
    let mut runtime = Runtime::new();
    let source = r#"
        function formABC() {
            const form = new FormData();
            form.append("a", "1");
            form.append("b", "2");
            form.append("c", "3");
            return form;
        }
        function same(actual, expected, label) {
            if (JSON.stringify(actual) !== JSON.stringify(expected))
                throw new Error(label + ": " + JSON.stringify(actual));
        }
        for (const method of ["entries", "keys", "values", Symbol.iterator]) {
            const form = formABC();
            const cursor = form[method]();
            if (!(cursor instanceof Iterator)) throw new Error("iterator does not inherit Iterator.prototype");
            if (cursor[Symbol.iterator]() !== cursor) throw new Error("iterator is not iterable");
            const select = (key, value) => method === "keys" ? key : method === "values" ? value : [key, value];
            same(cursor.next().value, select("a", "1"), "first entry");
            form.delete("b");
            form.set("c", "33");
            form.append("d", "4");
            same(Array.from(cursor), [select("c", "33"), select("d", "4")], String(method));
            same(cursor.next().done, true, "at end");
            form.append("e", "5");
            same(cursor.next(), { value: select("e", "5"), done: false }, "continue after append");

            const helperForm = formABC();
            const helperCursor = helperForm[method]();
            same(helperCursor.map((value, index) => {
                if (index === 0) {
                    helperForm.delete("b");
                    helperForm.set("c", "33");
                    helperForm.append("d", "4");
                }
                return [index, value];
            }).toArray(), [[0, select("a", "1")], [1, select("c", "33")], [2, select("d", "4")]], "live map");
            same(helperForm[method]().toArray(), [select("a", "1"), select("c", "33"), select("d", "4")], "direct toArray");
        }
        const form = formABC();
        const calls = [];
        const receiver = {};
        form.forEach(function (value, name, owner) {
            if (this !== receiver || owner !== form) throw new Error("wrong forEach receiver or owner");
            calls.push(name + ":" + value);
            if (name === "a") {
                form.set("b", "22");
                form.delete("c");
                form.append("d", "4");
            }
        }, receiver);
        same(calls, ["a:1", "b:22", "d:4"], "forEach");

        const file = new File([], "note.txt");
        const files = new FormData();
        files.append("file", file);
        const pair = files.entries().next().value;
        if (pair[1] !== file) throw new Error("underlying File identity was lost");
        pair[0] = "local-only";
        pair[1] = "not stored";
        if (files.get("file") !== file || files.has("local-only"))
            throw new Error("entry pair exposes stored state");
    "#;
    if let Completion::Throw { name, message } = runtime.eval(source).expect("source parses") {
        panic!("{name}: {message}");
    }
}
