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
            ["d = [1979-05-27T07:32:00Z, 07:32:00, 1979-05-27]", {d: ["1979-05-27T07:32:00Z", "07:32:00", "1979-05-27"]}],
        ];
        for (const [input, expected] of accepts) {
            const actual = JSON.stringify(parse(input));
            if (actual !== JSON.stringify(expected))
                throw new Error(JSON.stringify(input) + ": " + actual);
        }
        // Bun turns the space into a T; this only checks that the date and time stay one element.
        const spaced = parse("d = [1979-05-27 07:32:00, 1]").d;
        if (spaced.length !== 2 || !/^1979-05-27[ T]07:32:00$/.test(spaced[0]) || spaced[1] !== 1)
            throw new Error("spaced datetime: " + JSON.stringify(spaced));
    "##;
    if let Completion::Throw { name, message } = runtime.eval(source).expect("source parses") {
        panic!("{name}: {message}");
    }
}
