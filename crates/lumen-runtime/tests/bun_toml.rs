use lumen_runtime::{Completion, Runtime};

#[test]
fn arrays_require_a_closing_bracket() {
    Runtime::new()
        .eval_module(
            r#"
            for (const text of [
                "active = true\nports = [80, 443\nmode = 'local'\n",
                "ports = [",
                "ports = [80,",
                "ports = [[80]",
                "ports = ['not a delimiter: ]'",
            ]) {
                let error;
                try { Bun.TOML.parse(text); } catch (e) { error = e; }
                if (!(error instanceof SyntaxError)) throw Error("expected SyntaxError: " + text);
            }

            for (const text of [
                "ports = [80, 443]\nmode = 'local'",
                "ports = [\n 80, # first\n 443,\n]\nmode = 'local'",
            ]) {
                const value = Bun.TOML.parse(text);
                if (JSON.stringify(value.ports) !== "[80,443]" || value.mode !== "local")
                    throw Error("closed array changed: " + text);
            }

            const nested = Bun.TOML.parse('v = [[], ["]"], []]');
            if (JSON.stringify(nested.v) !== '[[],["]"],[]]') throw Error("wrong nested result");
            "#,
            "bun-toml-arrays.mjs",
        )
        .unwrap();
}

// Bun 1.5.0 recorded every expected value and message below.
#[test]
fn malformed_values_throw_bun_messages() {
    let mut runtime = Runtime::new();
    let source = r##"
        const parse = Bun.TOML.parse;
        const rejects = [
            ["a = 1\nb = [1, 2\nc = 3\n", "Expected ',' or ']' in an array but found 'c'"],
            ["b = [1, 2", "Expected ',' or ']' in an array but found end of file"],
            ["b = [1,\n 2,\n", "Unterminated array; expected ']'"],
            ["b = [", "Unterminated array; expected ']'"],
            ["b = [[1, 2], [3\nc = 1\n", "Expected ',' or ']' in an array but found 'c'"],
            ["b = [1 2]", "Expected ',' or ']' in an array but found '2'"],
            ["b = [1\n2]", "Expected ',' or ']' in an array but found '2'"],
            ["b = [,1]", "Expected a value but found ','"],
            ["b = [1,,2]", "Expected a value but found ','"],
            ["t = {x = 1, y = 2\nc = 3\n", "Expected ',' or '}' in an inline table but found 'c'"],
            ["t = {x = 1", "Expected ',' or '}' in an inline table but found end of file"],
            ["t = {x = 1 y = 2}", "Expected ',' or '}' in an inline table but found 'y'"],
            ["t = {x}", "Expected '=' after a key but found '}'"],
            ["t = {x = }", "Expected a value but found '}'"],
            ["t = {x = 1,, y = 2}", "Expected a key but found ','"],
            ['t = {"a,b" = 1,, c = 2}', "Expected a key but found ','"],
            ['t = {"ab = 1}', "Unterminated string"],
            ["b = [{x = 1}, {y = 2]", "Expected ',' or '}' in an inline table but found ']'"],
            ["a = \"abc\nb = 1\n", "Unterminated string; newlines must be escaped in basic strings"],
            ["a = 'abc\nb = 1\n", "Unterminated string; literal strings cannot contain newlines"],
            ["a = \"\"\"abc\nb = 1\n", "Unterminated string"],
            ["a =\nb = 1\n", "Missing value after '='; values must be on the same line"],
            ["a = 1 2", "Expected a newline or end of file after a key/value pair"],
            ["a", "Expected '=' after a key but found end of file"],
            ["[a", "Expected ']' to close a table header but found end of file"],
            ["[a] b = 1", "Expected a newline or end of file after a table header"],
            ['a = "\\q"', "Invalid escape sequence: 'q'"],
            ["a = 1\na = 2", "Cannot redefine key 'a'"],
            ['t = {"a" = 1, a = 2}', "Cannot redefine key 'a'"],
            ["t = {a = 1, a.b = 2}", "Cannot redefine key 'a'"],
            ["t = {a = {b = 1}, a.c = 2}", "Cannot extend table 'a' with a dotted key"],
            ["[a]\nb = 1\n[a]\nc = 1", "Cannot redefine table 'a'"],
            ["a = {b = 1}\n[a.c]\nd = 1", "Cannot extend inline table 'a'"],
            ["a = []\n[[a]]", "Cannot extend array 'a'"],
        ];
        for (const [input, message] of rejects) {
            let error;
            try { parse(input); } catch (e) { error = e; }
            if (!(error instanceof SyntaxError))
                throw new Error(JSON.stringify(input) + " did not throw a SyntaxError");
            if (error.message !== "TOML Parse error: " + message)
                throw new Error(JSON.stringify(input) + ": " + error.message);
        }
        const accepts = [
            ["a = 1\nb = [1, 2]\nc = 3\n", {a: 1, b: [1, 2], c: 3}],
            ["b = [\n  1, # one ] ,\n  2,\n]\nc = 3\n", {b: [1, 2], c: 3}],
            ["b = [1, 2, ]", {b: [1, 2]}],
            ["b = []", {b: []}],
            ["b = [\"a]\", 'b,', \"#not\"]", {b: ["a]", "b,", "#not"]}],
            ["b = [[1, 2], [\"a\", 'b'], [{x = [1]}]]", {b: [[1, 2], ["a", "b"], [{x: [1]}]]}],
            ["b = [-1, +2, 1_000, 0x1F, 1e3, true]", {b: [-1, 2, 1000, 31, 1000, true]}],
            ["t = {x = 1,\n y = 2}\n", {t: {x: 1, y: 2}}],
            ["t = {x = 1,}", {t: {x: 1}}],
            ['t = {"a,b" = 1}', {t: {"a,b": 1}}],
            ["t = {'a,b' = 1}", {t: {"a,b": 1}}],
            ['t = {"a\\",b" = 1, c = 2}\nx = 3\n', {t: {'a",b': 1, c: 2}, x: 3}],
            ['a = "q\\"#not" # comment\nb = 1\n', {a: 'q"#not', b: 1}],
            ['t = {"a}b" = 1, "c=d" = 2}', {t: {"a}b": 1, "c=d": 2}}],
            ['t = {"a".b = 1, "a".c = 2}', {t: {a: {b: 1, c: 2}}}],
            ['t = {"a.b" = 1}', {t: {"a.b": 1}}],
            ["t = {a . 'b.c' . d = 1}", {t: {a: {"b.c": {d: 1}}}}],
            ['"a.b".c = 1\n"a.b".d = 2', {"a.b": {c: 1, d: 2}}],
            ['["a#]".b]\nc = 1', {"a#]": {b: {c: 1}}}],
            ["[a.b]\nc = 1\n[a]\nd = 2", {a: {b: {c: 1}, d: 2}}],
            ["[[a]]\nb = 1\n[a.c]\nd = 1\n[[a]]\nb = 2", {a: [{b: 1, c: {d: 1}}, {b: 2}]}],
            ["a = '''\n# not a comment\nit's'''\nb = 1", {a: "# not a comment\nit's", b: 1}],
            ['a = """\n[x] # "quoted" = {\n"""\nb = 1', {a: '[x] # "quoted" = {\n', b: 1}],
            ['a = """"q""""', {a: '"q"'}],
            ['a = """one \\\n   two\\t"""', {a: "one two\t"}],
            ['a = "\\u00e9\\x41"', {a: "\u00e9A"}],
            ["a = 1\r\nb = [1,\r\n2]\r\n", {a: 1, b: [1, 2]}],
            ["d = [1979-05-27T07:32:00Z, 07:32:00, 1979-05-27]", {d: ["1979-05-27T07:32:00Z", "07:32:00", "1979-05-27"]}],
        ];
        for (const [input, expected] of accepts) {
            const actual = JSON.stringify(parse(input));
            if (actual !== JSON.stringify(expected))
                throw new Error(JSON.stringify(input) + ": " + actual);
        }
        // Bun returns Temporal values for dates; Lumen returns the text they serialize to.
        const spaced = JSON.stringify(parse("d = [1979-05-27 07:32:00, 1]"));
        if (spaced !== '{"d":["1979-05-27T07:32:00",1]}') throw new Error("spaced datetime: " + spaced);
        // `__proto__` is an ordinary key and must not reach Object.prototype.
        for (const input of ["[__proto__]\nx = 1", "__proto__.x = 1", "t = {__proto__.x = 1}"]) {
            const value = parse(input), owner = input[0] === "t" ? value.t : value;
            if ({}.x !== undefined) throw new Error(JSON.stringify(input) + " changed Object.prototype");
            if (!Object.hasOwn(owner, "__proto__") || JSON.stringify(owner) !== '{"__proto__":{"x":1}}')
                throw new Error(JSON.stringify(input) + ": " + JSON.stringify(value));
        }
    "##;
    if let Completion::Throw { name, message } = runtime.eval(source).expect("source parses") {
        panic!("{name}: {message}");
    }
}
