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
