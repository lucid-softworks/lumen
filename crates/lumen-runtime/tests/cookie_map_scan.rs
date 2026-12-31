use lumen_runtime::Runtime;

#[test]
fn cookie_map_scan() {
    Runtime::new()
        .eval_module(
            r#"
            const plain = new Bun.CookieMap("a=1; b=; bad; a=last; c=x=y");
            if (JSON.stringify([...plain]) !== '[["a","last"],["b",""],["c","x=y"]]') throw Error("plain scan");
            const map = new Bun.CookieMap("bad; ; a=b=c ; x=%20; a=last; y=%zz; z=; trailing");
            if (JSON.stringify([...map]) !== '[["a","last"],["x"," "],["y","%zz"],["z",""]]') throw Error("scan");
            const pairs = new Bun.CookieMap("\uFEFFa = b=c ; =empty; ü=🍪; q=%3B%3D; bad; ;");
            if (JSON.stringify([...pairs]) !== '[["a","b=c"],["","empty"],["ü","🍪"],["q",";="]]')
                throw Error("field boundaries");
            map.delete("x");
            if (map.toSetCookieHeaders().length) throw Error("unexpected outgoing cookies");
            map.set("x", "new");
            if (map.toSetCookieHeaders().length !== 1) throw Error("missing cookie");
            "#,
            "cookie_map_scan.mjs",
        )
        .unwrap();
}

#[test]
fn lazy_cookie_lookup_is_independent_and_guards_overrides() {
    Runtime::new()
        .eval_module(
            r#"
            const C = Bun.CookieMap;
            const source = "a=old; a=🍪; z=%3B%20; empty=; invalid=%xz; __proto__=yes";
            const a = new C(source), b = new C(source);
            if (a.get("a") !== "🍪" || a.get("__proto__") !== "yes" ||
                a.get("missing") !== undefined || a.get("empty") !== "" ||
                a.get("z") !== "; " || a.get("invalid") !== "%xz") throw Error("raw lookup");
            Object.freeze(b);
            b.set("a","changed");
            if (a.get("a") !== "🍪" || b.get("a") !== "changed") throw Error("shared state");
            if (new C([["a",3]]).get("a") !== "3" || new C({b:"4"}).get("b") !== "4" ||
                new C().size !== 0 || !(a instanceof C)) throw Error("construction");
            class Jar extends C {}
            const jar = new Jar(source);
            if (!(jar instanceof Jar) || jar.get("a") !== "🍪") throw Error("subclass");
            async function sum(api, input, key) {
                await 0;
                let n = 0;
                for(let i = 0; i < 400; i++) {
                    const x = new api.C(input);
                    n += x.get(key).length + x.get("a").length;
                }
                return n;
            }
            if (await sum({C}, source, "empty") !== 800) throw Error("UTF-16");
            async function batch(api, headers){
                await 0;
                let n=0;
                for(let i=0;i<headers.length;i++){
                    const x=new api.C(headers[i]);
                    n+=x.get("a").length+x.get("b").length;
                }
                return n;
            }
            const headers=Array.from({length:400},(_,i)=>"a="+i+"; b=🍞");
            if (await batch({C},headers)!==1890) throw Error("changing headers");
            let reads=0;
            Object.defineProperty(headers,320,{get(){reads++;return "a=%31;b=ok"}});
            if (await batch({C},headers)!==1888 || reads!==1) throw Error("index accessor");
            let calls = 0;
            const api = {get C() { calls++; return C; }};
            if (await sum(api, source, "a") !== 1600 || calls !== 400) throw Error("getter");
            calls = 0;
            C.prototype.get = function() { calls++; return "xyz"; };
            if (await sum({C},source,"a") !== 2400 || calls !== 800) throw Error("method");
            "#,
            "lazy_cookie.mjs",
        )
        .unwrap();
}
