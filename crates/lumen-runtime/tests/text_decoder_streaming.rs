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

#[test]
fn text_decoder_accepts_shared_array_buffer() {
    Runtime::new()
        .eval_module(
            r#"
            const shared = new SharedArrayBuffer(2);
            const bytes = new Uint8Array(shared);
            bytes.set([104, 105]);
            const decoder = new TextDecoder();
            if (decoder.decode(bytes) !== "hi") throw Error("shared view");
            if (decoder.decode(shared) !== "hi") throw Error("shared buffer");

            bytes.set([0xe2, 0x82]);
            if (decoder.decode(shared, {stream:true}) !== "" ||
                decoder.decode(Uint8Array.of(0xac)) !== "€") throw Error("shared prefix");
            "#,
            "text_decoder_shared_array_buffer.mjs",
        )
        .unwrap();
}

#[test]
fn text_decoder_checks_shared_buffer_brand() {
    Runtime::new()
        .eval_module(
            r#"
            const decoder = new TextDecoder();
            const buffer = new SharedArrayBuffer(1);
            new Uint8Array(buffer)[0] = 65;
            Object.setPrototypeOf(buffer, null);
            if (decoder.decode(buffer) !== "A") throw Error("shared buffer without prototype");

            const other = Object.assign(Object.create(SharedArrayBuffer.prototype), {0: 65, length: 1});
            let error;
            try { decoder.decode(other); } catch (e) { error = e; }
            if (!(error instanceof TypeError)) throw Error("expected TypeError for non-buffer");
            "#,
            "text_decoder_shared_buffer_brand.mjs",
        )
        .unwrap();
}
