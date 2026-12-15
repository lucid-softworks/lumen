use super::*;
use crate::{Completion, Engine};

fn eval(engine: &mut Engine, src: &str) -> String {
    match engine.eval(src, false).unwrap() {
        Completion::Value(v) => v,
        Completion::Throw { name, message } => panic!("{name}: {message}"),
    }
}

fn warm(src: &str) -> Engine {
    let mut engine = Engine::new();
    engine.set_tier(Tier::Jit);
    engine.set_tier_threshold(0);
    eval(&mut engine, src);
    let f = engine
        .interp
        .global
        .borrow()
        .props
        .get("query")
        .unwrap()
        .value();
    let f = f.as_obj().unwrap().borrow();
    let Callable::User(u) = &f.call else { panic!() };
    let chunk = u.func.code.get().unwrap().as_ref().unwrap();
    assert!(chunk.text_plan.get().is_some_and(Option::is_some));
    assert!(chunk.jit.get().is_none());
    engine
}

#[test]
fn guarded_reads_and_match_state() {
    let mut engine = warm(
        r#"
            var rows=[{body:"🥭x7"}];
            function query() {
                var re=/x(\d)/g, m=re.exec(rows[0].body);
                if(m) return m[1]+"/"+m.index+"/"+re.lastIndex; return "none";
            }
            query(); /other(.)/.exec("other!"); query();
        "#,
    );
    assert_eq!(
        eval(
            &mut engine,
            r#"[query(),RegExp.$1,RegExp.leftContext,RegExp.input].join("|")"#
        ),
        "7/2/4|7|🥭|🥭x7"
    );
    assert_eq!(eval(&mut engine, r#"rows[0].body="x8"; query()"#), "8/0/2");
    assert_eq!(
        eval(
            &mut engine,
            r#"query(); rows=[{body:"bad"}]; query(); /other(.)/.exec("other!"); query()+RegExp.$1"#
        ),
        "none!"
    );
    assert_eq!(
        eval(
            &mut engine,
            r#"
            var gets=0;
            Object.defineProperty(rows[0],"body",{get(){ gets++; throw "stop"; }});
            try { query(); } catch(e) { e+gets }
        "#
        ),
        "stop1"
    );
}

#[test]
fn method_and_prototype_invalidation() {
    let src = r#"
            function query(s) {
                var fields=s.split(/,/);
                var out=[];
                out.push(fields[0].replace(/(a)/g,"!"));
                return out.join("|");
            }
            query("a,b"); query("a,b");
        "#;
    for change in [
        "RegExp.prototype.exec=function(){ throw 'changed'; }",
        "Object.defineProperty(RegExp,Symbol.species,{get(){throw 'changed'}})",
        "Object.defineProperty(RegExp.prototype,'global',{get(){throw 'changed'}})",
        "String.prototype.replace=function(){ throw 'changed' }",
        "Array.prototype.join=function(){ throw 'changed' }",
        "Object.defineProperty(Array.prototype,'0',{set(v){throw 'changed'}})",
    ] {
        let mut engine = warm(src);
        assert_eq!(
            eval(
                &mut engine,
                &format!(r#"{change}; try {{query("a,b")}} catch(e) {{e}}"#)
            ),
            "changed",
            "{change}"
        );
    }
}

#[test]
fn changing_paths_and_escaping_values() {
    let mut engine = warm(
        r#"
            function query(s, mode) {
                var m=/(.)/s.exec(s);
                if(mode) return m;
                return m[0];
            }
            query("a",false); query("a",false);
        "#,
    );
    assert_eq!(
        eval(
            &mut engine,
            r#"
            var a=query("a",true); a[0]="bad";
            var b=query("a",true);
            [a===b,b[0],query("ç",false)].join("|")
        "#
        ),
        "false|a|ç"
    );
    assert_eq!(
        eval(
            &mut engine,
            r#"
            var hits=0, shared=/(.)/g;
            function step(s) {
                var x=/z/.exec(s);
                return shared.exec(s)[1];
            }
            function effect(s) {
                return s.replace(/./,function(){hits++;return hits+""});
            }
            step("xy")+step("xy")+shared.lastIndex+effect("a")+effect("a")
        "#
        ),
        "xy212"
    );
}

#[test]
fn numeric_guards_distinguish_negative_zero() {
    let mut engine = warm(
        r#"
            function query(n) { var m=/x/.exec("x"); return n; }
            query(0); query(0);
        "#,
    );
    assert_eq!(eval(&mut engine, "1/query(-0)"), "-Infinity");
}

#[test]
fn fallback_after_private_effects_runs_observable_work_once() {
    let mut engine = warm(
        r#"
        function query(row){
            var x=/(.)/g.exec(row.text);
            return x[1]+row.suffix;
        }
        query({text:"xy",suffix:"!"});
    "#,
    );
    assert_eq!(
        eval(
            &mut engine,
            r#"
        var count=0;
        var row={text:"cat",get suffix(){count++;throw RegExp.$1}};
        try {query(row)} catch(e) {e+count}
    "#
        ),
        "c1"
    );
}

#[test]
fn changed_strings_and_fold_boundaries() {
    let mut engine = warm(
        r#"
        function query(s){
            var text=s.replace(/([xyz])/g,"+$&");
            var h=0;
            for(var n=0;n<text.length;n++) h=(h*5+text.charCodeAt(n)*3+9)|0;
            return h;
        }
        query("abc");
    "#,
    );
    assert_eq!(
        eval(
            &mut engine,
            r#"
        var ok=true;
        for(var k=0;k<34;k++) {
            var s="a".repeat(k)+"z🐚\ud800", t=s.replace(/([xyz])/g,"+$&"), h=0;
            for(var j=0;j<t.length;j++) h=(h*5+t.charCodeAt(j)*3+9)|0;
            if(query(s)!==h) ok=false;
        }
        ok
    "#
        ),
        "true"
    );
}

#[test]
fn mapped_arguments_and_proxy_reads_use_live_values() {
    let mut engine = warm(
        r#"
        function query(rows) {return /([a-z]+)/.exec(rows[0])[1];}
        query(["before"]);
    "#,
    );
    assert_eq!(
        eval(
            &mut engine,
            r#"
        function test(x){x="after";return query(arguments);}
        test("before");
    "#
        ),
        "after"
    );
    assert_eq!(
        eval(
            &mut engine,
            r#"
        var reads=0;
        query(new Proxy(["before"], {get(){reads++;return "trap"}}))+reads;
    "#
        ),
        "trap1"
    );
}

#[test]
fn register_payloads_keep_tags_and_full_offsets() {
    for n in [i32::MIN, -1, 0, 1, i32::MAX] {
        let v = V::integer(n);
        assert_eq!(v.int(), Some(n));
        assert_eq!(v.string(), None);
        assert_eq!(v.truth(), n != 0);
        assert_ne!(v, V::boolean(n != 0));
    }
    for (a, b) in [(0, 0), (65535, 65536), (65537, LIMIT), (LIMIT, LIMIT)] {
        let span = Span::new(a as u32, b as u32);
        let v = V::span(span);
        assert_eq!(v.string(), Some(span));
        assert_eq!(v.int(), None);
        assert_eq!(v.truth(), a != b);
    }
}

#[test]
fn wide_captures_and_fallback_keep_identity_and_effect_order() {
    let mut engine = warm(
        r#"
        function query(s, suffix) {
            var re = /:(.*)/g, m = re.exec(s);
            if (!m) return null;
            if (m[1] === suffix) return re.lastIndex;
            return m[1] + suffix;
        }
        query(":abc", "abc"); query(":abc", "!");
        "#,
    );
    assert_eq!(
        eval(
            &mut engine,
            r#"
        var s = "x".repeat(65536) + ":🥝";
        [query(s, "🥝"), query(s, ""), query(":", ""), query("missing", "") === null].join("|")
        "#
        ),
        "65539|🥝|1|true"
    );
    assert_eq!(
        eval(
            &mut engine,
            r#"
        var calls = 0, obj = { valueOf() { calls++; throw RegExp.$1; } };
        try { query(s, obj); } catch (e) { e + calls }
        "#
        ),
        "🥝1"
    );
    assert_eq!(
        eval(
            &mut engine,
            r#"
        var original = RegExp.prototype.exec;
        RegExp.prototype.exec = function() { calls++; return [0, "patched"]; };
        var patched = query(s, "!");
        RegExp.prototype.exec = original;
        patched + calls + query(s, "!")
        "#
        ),
        "patched!2🥝!"
    );
}

#[test]
fn frame_indices_are_scoped_to_their_value_kind() {
    let mut engine = warm(
        r#"
        function query(s, a, b) {
            var r = /(.)/, m = r.exec(s), list = [];
            if (r === m || m === list || list === r || m === r.exec(s)) return false;
            if (a === b) return m[1] === s;
            return false;
        }
        query("x", 1, 1);
        "#,
    );
    assert_eq!(
        eval(
            &mut engine,
            r#"
        var shared = {};
        [query("x", false, 0), query("a", true, true), query("b", shared, shared),
         query("c", shared, {}), query("d", null, undefined)].join("|")
        "#
        ),
        "false|true|true|false|false"
    );
}

#[test]
fn retained_matches_survive_misses_and_short_concatenations() {
    let mut engine = warm(
        r#"
            function query(text, suffix) {
                var re=/(a)|(b)/g;
                var first=re.exec(text), second=re.exec(text);
                if (!first || !second || re.exec(text)) return "other";
                if (first[2] !== undefined || second[1] !== undefined) return "wrong";
                return first[1]+suffix+second[2]+suffix+first.index+":"+second.index;
            }
            query("ab", ""); query("ab", "xx");
        "#,
    );
    for suffix in ["", "x", "🥭", "a🥭", "🥭🥭", "abcde"] {
        assert_eq!(
            eval(&mut engine, &format!("query('🥭a--b','{suffix}')")),
            format!("a{suffix}b{suffix}2:5")
        );
        assert_eq!(eval(&mut engine, "query('aba','')"), "other");
    }
    // A failed speculative conversion must replay the call exactly once.
    assert_eq!(
        eval(
            &mut engine,
            "var n=0; query('ab',{toString(){return ++n}})+'/'+n"
        ),
        "a1b20:1/2"
    );
}
