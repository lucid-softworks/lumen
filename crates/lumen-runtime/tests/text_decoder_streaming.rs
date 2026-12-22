use lumen_runtime::Runtime;

#[test]
fn text_decoder_streaming() {
    Runtime::new()
        .eval_module(
            r#"
            const decoder = new TextDecoder();
            const bytes = Uint8Array.of(0xef,0xbb,0xbf,0xe2,0x82,0xac,0xef,0xbb,0xbf,0xf0,0x9f,0x98,0x80);
            for (let split = 0; split <= bytes.length; split++) {
                const a = decoder.decode(bytes.subarray(0,split), {stream:true});
                const b = decoder.decode(bytes.subarray(split), {stream:true});
                if (a + b + decoder.decode() !== "€\ufeff😀") throw Error("split " + split);
            }
            const part = Uint8Array.of(0xe2,0x82);
            if (decoder.decode(part,{stream:true}) !== "" || decoder.decode() !== "\ufffd")
                throw Error("incomplete flush");
            const fatal = new TextDecoder("utf-8", {fatal:true});
            fatal.decode(part,{stream:true});
            let failed = false;
            try { fatal.decode(); } catch (e) { failed = e instanceof TypeError; }
            if (!failed || fatal.decode(Uint8Array.of(65)) !== "A") throw Error("fatal flush");
            if (decoder.decode(Uint8Array.of(0xe0,0x80), {stream:true}) !== "\ufffd\ufffd")
                throw Error("malformed prefix");
            "#,
            "text_decoder_streaming.mjs",
        )
        .unwrap();
}
