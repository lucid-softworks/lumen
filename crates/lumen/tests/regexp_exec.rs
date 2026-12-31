//! Repeated exec searches must still publish fresh results and observable state.
use lumen::{bytecode::Tier, Completion, Engine};

fn check(source: &str) {
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(0);
        let script = format!(
            "function assert(ok) {{ if (!ok) throw Error('assertion failed'); }}
             function run() {{ {source} }} run(); 'passed'"
        );
        match engine.eval(&script, false).unwrap() {
            Completion::Value(v) => assert_eq!(v, "passed", "{tier:?}"),
            Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
        }
    }
}

#[test]
fn global_captures_are_fresh_and_keep_legacy_state() {
    check(
        r#"
        const re = /(?<key>[a-z]+)(?:=(\d+))?/dgu;
        const text = "🌍cat=42 dog";
        for (let n = 0; n < 8; n++) {
            const m = re.exec(text);
            assert(m.index === 2 && m.input === text && re.lastIndex === 8);
            assert(m[1] === "cat" && m.groups.key === "cat" && m[2] === "42");
            assert(m.indices.groups.key.join() === "2,5" && m.indices[2].join() === "6,8");
            assert(Object.keys(m).join() === "0,1,2,index,input,groups,indices");
            assert(RegExp.$2 === "42" && RegExp.leftContext === "🌍");
            m[1] = m.groups.key = "changed";
            m.indices.groups.key[0] = 0;
            delete m.index;
            const next = re.exec(text);
            assert(next.index === 9 && next[2] === undefined && next.indices[2] === undefined);
            assert(re.exec(text) === null && re.lastIndex === 0 && RegExp.$1 === "dog");
        }
        "#,
    );
}

#[test]
fn exact_search_offsets_and_program_changes() {
    check(
        r#"
        const a = /(a+)/gy, b = /(b+)/gy, empty = /(?=(a))/g;
        for (let n = 0; n < 8; n++) {
            a.lastIndex = 1;
            assert(a.exec("xaa")[1] === "aa");
            a.lastIndex = 2;
            assert(a.exec("xaa")[1] === "a");
            a.lastIndex = 1;
            assert(a.exec("xbb") === null && a.lastIndex === 0);
            b.lastIndex = 1;
            assert(b.exec("xbb")[1] === "bb");
            assert(empty.exec("aa")[1] === "a" && empty.lastIndex === 0);
        }
        a.lastIndex = { valueOf() { a.compile("(x)", "g"); return 0; } };
        assert(a.exec("xaa")[1] === "x");
        a.lastIndex = 0;
        Object.defineProperty(a, "lastIndex", {writable:false});
        let threw = false;
        try { a.exec("xaa"); } catch (e) { threw = e instanceof TypeError; }
        assert(threw);
        "#,
    );
}

#[test]
fn warmed_capture_elements_detach_on_writes_and_reflection() {
    check(
        r#"
        const input = "blue=52";
        const r = /([a-z]+)=(\d+)(!)?/g;
        function next() { r.lastIndex = 0; return r.exec(input); }
        next();
        const saved = next();
        for (let n=0; n<100; n++) {
            const m = next();
            assert(m !== saved && m.join() === "blue=52,blue,52,");
            assert(Object.hasOwn(m, 3) && m[3] === undefined);
            m[1] = n;
            Object.defineProperty(m, "2", {get(){return 10;}});
            delete m[0];
            m.push("extra");
            m.length = 1;
            assert(saved[0] === input && saved[1] === "blue" && saved[2] === "52");
            assert(saved.length === 4 && saved.index === 0);
        }
        const frozen = Object.freeze(next());
        const fresh = next();
        fresh[1] = "red";
        assert(frozen[1] === "blue" && next()[1] === "blue");
        "#,
    );
}

#[test]
fn integer_string_addition_preserves_aliases_and_coercion() {
    check(
        r#"
        function render(x, s) { return x + s + x; }
        const values = [0, -0, -1, 2147483647, -2147483648, 2147483648,
                        -2147483649, 1.25, NaN, Infinity, -Infinity];
        for (let i=0; i<100; i++) {
            for (const x of values) {
                const s = "\ud800*\udfff";
                const expected = String(x);
                assert(render(x,s) === expected + s + expected);
                assert(s === "\ud800*\udfff");
            }
        }
        let calls = 0;
        assert(render({valueOf(){return ++calls;}}, "a") === "1a2");
        assert(calls === 2);
        "#,
    );
}

#[test]
fn projected_matches_publish_last_success_and_preserve_array_semantics() {
    check(
        r#"
        function collect(re, text, out, prefix) {
            var m;
            while ((m = re.exec(text)) !== null) {
                out.push(prefix + m[2] + "/" + m.index + "/" + m[1]);
            }
            assert(m === null && Object.is(re.lastIndex, 0));
        }
        const re = /([a-z]+)=(\d+)/dgu;
        for (let n=0; n<30; n++) {
            const out = [];
            collect(re, "🌍x=12 y=9", out, "@");
            collect(re, "z=5", out, "*");
            re.lastIndex = -0;
            collect(re, "none", out, "");
            assert(RegExp.$1 === "z" && RegExp.$2 === "5" && RegExp.input === "z=5");
            assert(out.join() === "@12/2/x,@9/7/y,*5/0/z");
            assert(Object.keys(out).join() === "0,1,2");
            const p = Object.getOwnPropertyDescriptor(out, 1);
            assert(p.enumerable && p.writable && p.configurable);
            out[1] = 42;
            assert(out.pop() === "*5/0/z" && out[1] === 42);
        }
        const partial = [];
        re.lastIndex = 4;
        collect(re, "a=6 b=7", partial, "!");
        assert(partial.join() === "!7/4/b");
        "#,
    );
}

#[test]
fn projected_matches_decline_without_replaying_effects() {
    check(
        r#"
        function collect(re, text, out) {
            var m;
            while ((m = re.exec(text)) !== null) out.push(m[1] + "-" + m[2]);
            return out;
        }
        const re = /(a)(b)?/g;
        for (let j=0;j<30;j++) assert(collect(re,"ab a",[]).join() === "a-b,a-undefined");
        const log = [];
        const target = {push(x) {log.push(x, re.lastIndex);}};
        collect(re,"ab a",target);
        assert(log.join() === "a-b,2,a-undefined,4");
        let calls = 0;
        re.exec = function() { return ++calls === 1 ? ["", "one","two"] : null; };
        assert(collect(re,"ab",[]).join() === "one-two" && calls === 2);
        delete re.exec;
        const frozen = Object.freeze([]);
        let threw = false;
        try { collect(re, "ab a", frozen); } catch (e) { threw = e instanceof TypeError; }
        assert(threw && re.lastIndex === 2 && RegExp.$2 === "b");
        "#,
    );
}

#[test]
fn projected_matches_respect_indexed_getters_and_prototype_changes() {
    check(
        r#"
        const subjects = ["11 22"];
        function collect(n) {
            var r = /(\d+)/g, out = [], m;
            while ((m = r.exec(subjects[n]))) out.push(m[1]);
            return out;
        }
        for (let n=0; n<30; n++) assert(collect(0).join() === "11,22");
        let reads = 0;
        Object.defineProperty(subjects, 0, {configurable:true, get() {
            reads++;
            return reads === 1 ? "33" : "44 55";
        }});
        assert(collect(0).join() === "33,55" && reads === 3);
        Object.defineProperty(subjects, 0, {value:"66 77"});
        const push = Array.prototype.push;
        let count = 0;
        Array.prototype.push = function (v) { count++; return push.call(this, "p" + v); };
        assert(collect(0).join() === "p66,p77" && count === 2);
        Array.prototype.push = push;
        let intercepted;
        Object.defineProperty(Array.prototype, 0, {configurable:true, set(x) {intercepted=x;}});
        const result = collect(0);
        delete Array.prototype[0];
        assert(intercepted === "66" && result.length === 2 && !(0 in result) && result[1] === "77");
        "#,
    );
}

#[test]
fn cached_search_rechecks_live_inputs_and_publishes_last_success() {
    check(
        r#"
        var words = ['a1', 'a22', 'miss', 'a333', 'miss'], re = /a(\d+)/;
        function scan(n) {
            for (var i = 0; i < n; i++) re.exec(words[i]);
        }
        for (var k = 0; k < 80; k++) {
            /(reset)/.exec('reset');
            scan(5);
            assert(RegExp.$1 === '333' && RegExp.input === 'a333');
        }
        scan(3);
        assert(RegExp.$1 === '22');
        words[3] = 'miss';
        words[1] += '7';
        scan(5);
        assert(RegExp.$1 === '227');
        re = /m(iss)/;
        scan(5);
        assert(RegExp.$1 === 'iss');
        words = ['x','y','z','x','y'];
        for (var k = 0; k < 3; k++) {
            /(keep)/.exec('keep');
            scan(5);
            assert(RegExp.$1 === 'keep');
        }
        var hits = 0;
        words[0] = 'miss';
        Object.defineProperty(words, '4', {get() {
            hits++;
            assert(RegExp.$1 === 'iss');
            throw 19;
        }});
        try { scan(5); throw 20 } catch (e) { assert(e === 19) }
        assert(hits === 1);
        "#,
    );
}

#[test]
fn cached_replace_guards_stateful_regexp_and_indexed_prototype() {
    check(
        r#"
        var words = ['x1','x22','x3','-'], re = /x(\d+)/g;
        function replace() {
            for (var i = 0; i < 4; i++) words[i].replace(re, '');
        }
        for (var k = 0; k < 70; k++) {
            re.lastIndex = 5;
            replace();
            assert(re.lastIndex === 0 && RegExp.$1 === '3');
        }
        var hits = 0;
        delete words[3];
        var proto = Object.create(Array.prototype);
        Object.defineProperty(proto, '3', {get() {
            hits++;
            assert(re.lastIndex === 0);
            return 'x42';
        }});
        Object.setPrototypeOf(words, proto);
        replace();
        assert(hits === 1 && RegExp.$1 === '42');
        words = ['x1','x22','x3','-'];
        replace();
        Object.defineProperty(re, 'lastIndex', {writable:false});
        try { replace(); throw 20 } catch(e) { assert(e instanceof TypeError) }
        "#,
    );
}

#[test]
fn indexed_search_prefix_rechecks_storage_and_replays_aliases_once() {
    check(
        r#"
        var rows = [], re = /([a-z])/g, alias = re;
        function scan(n) {
            for (var i = 0; i < n; i++) {
                re.exec(rows[i]);
                alias.exec(rows[i]);
            }
        }
        for (var k = 0; k < 32; k++) rows.push("abc");
        for (var j = 0; j < 50; j++) {
            re.lastIndex = 0;
            scan(31);
            assert(re.lastIndex === 2 && RegExp.$1 === "b");
        }
        rows = [0];
        for (var m = 0; m < 32; m++) rows[m] = "xyz";
        re.lastIndex = 0;
        scan(31);
        assert(re.lastIndex === 2 && RegExp.$1 === "y");
        var reads = 0;
        Object.defineProperty(rows, "31", {get() {
            reads++;
            if (reads === 1) {
                assert(re.lastIndex === 2 && RegExp.$1 === "y");
                return "123q";
            }
            assert(re.lastIndex === 4 && RegExp.$1 === "q");
            throw 17;
        }});
        re.lastIndex = 0;
        scan(31);
        assert(reads === 0);
        re.lastIndex = 0;
        try { scan(32); throw 18; } catch (e) { assert(e === 17); }
        assert(reads === 2 && re.lastIndex === 4);
        "#,
    );
}

#[test]
fn cached_batch_rechecks_fixed_and_indexed_inputs_in_execution_order() {
    check(
        r#"
        var rows = [], fixed = "b1", first = /a(\d+)/, second = /b(\d+)/;
        function scan(n) {
            for (var i = 0; i < n; i++) {
                first.exec(rows[i]);
                second.exec(fixed);
            }
            return RegExp.$1;
        }
        for (var i = 0; i < 12; i++) rows.push("a" + i);
        for (var j = 0; j < 40; j++) assert(scan(12) === "1");
        fixed = "miss";
        for (var j = 0; j < 40; j++) assert(scan(12) === "11");
        rows[11] = "miss";
        assert(scan(12) === "10");
        fixed = "b42";
        assert(scan(12) === "42");
        var reads = 0;
        Object.defineProperty(rows, "11", {get() {
            reads++;
            assert(RegExp.$1 === "42");
            fixed = "miss";
            return "a99";
        }});
        assert(scan(12) === "99" && reads === 1);
        "#,
    );
}

#[test]
fn replacement_callbacks_use_the_original_capture_spans() {
    check(
        r#"
        const re = /([a-z]+)(?:=(\d+))?/gu;
        const input = "🌍cat=42 dog";
        const seen = [];
        const result = input.replace(re, function (match, key, value, offset, text) {
            assert(arguments.length === 5 && text === input);
            if (!seen.length) {
                assert(re.lastIndex === 0 && RegExp.$1 === "dog");
                re.exec = () => { throw Error("unexpected exec"); };
                /(other)/.exec("other");
            }
            seen.push([match, key, value, offset]);
            return key.toUpperCase();
        });
        assert(result === "🌍CAT DOG");
        assert(seen.length === 2 && seen[0].join() === "cat=42,cat,42,2");
        assert(seen[1][2] === undefined && seen[1][3] === 9);
        assert(RegExp.$1 === "other");
        assert("ab".replace(/(?=(.))/g, (_, c) => c) === "aabb");
        assert("abcde".replace(/(a)(b)(c)(d)(e)/, (_, a,b,c,d,e) => e+d+c+b+a) === "edcba");
        "#,
    );
}
