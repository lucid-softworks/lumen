use lumen::{Completion, Engine};

fn eval(src: &str) -> String {
    let mut engine = Engine::new();
    match engine.eval(src, false).expect("source parses") {
        Completion::Value(v) => v,
        Completion::Throw { name, message } => panic!("uncaught {name}: {message}"),
    }
}

#[test]
fn uint8array_hex_and_base64_roundtrip_and_edge_cases() {
    assert_eq!(
        eval(
            r#"
            const all = new Uint8Array(256);
            for (let i = 0; i < 256; i++) all[i] = i;
            const hex = all.toHex();
            if (hex.length !== 512) throw Error('len ' + hex.length);
            const back = Uint8Array.fromHex(hex);
            for (let i = 0; i < 256; i++) {
                if (back[i] !== i) throw Error('byte ' + i);
            }
            if (new Uint8Array([]).toHex() !== '') throw Error('empty');
            if (new Uint8Array([0, 15, 16, 255]).toHex() !== '000f10ff') throw Error('basic');
            if (Uint8Array.fromHex('0A0bFF').join(',') !== '10,11,255') throw Error('upper');

            const dst = new Uint8Array(4);
            const ok = dst.setFromHex('deadbeef00');
            if (ok.read !== 8 || ok.written !== 4 || dst.toHex() !== 'deadbeef') {
                throw Error('setFromHex max ' + JSON.stringify(ok));
            }
            const dst2 = new Uint8Array(4);
            let badAsciiErr = '';
            try { dst2.setFromHex('0aZZ'); } catch (e) { badAsciiErr = e.name; }
            if (badAsciiErr !== 'SyntaxError' || dst2[0] !== 0x0a || dst2[1] !== 0) {
                throw Error('bad ascii ' + badAsciiErr + ' ' + dst2.toHex());
            }
            const dst3 = new Uint8Array(4);
            let badUniErr = '';
            try { dst3.setFromHex('0aé!'); } catch (e) { badUniErr = e.name; }
            if (badUniErr !== 'SyntaxError' || dst3[0] !== 0x0a || dst3[1] !== 0) {
                throw Error('bad uni ' + badUniErr + ' ' + dst3.toHex());
            }
            let oddErr = '';
            try { Uint8Array.fromHex('abc'); } catch (e) { oddErr = e.name; }
            if (oddErr !== 'SyntaxError') throw Error('odd ' + oddErr);

            if (new Uint8Array([]).toBase64() !== '') throw Error('b64 empty');
            if (new Uint8Array([0xfb]).toBase64() !== '+w==') throw Error('b64 1');
            if (new Uint8Array([0xfb, 0xff]).toBase64() !== '+/8=') throw Error('b64 2');
            if (new Uint8Array([0xfb, 0xff]).toBase64({ alphabet: 'base64url', omitPadding: true }) !== '-_8') {
                throw Error('b64 url');
            }
            if (new Uint8Array([1, 2, 3]).toBase64() !== 'AQID') throw Error('b64 3');
            'ok';
            "#
        ),
        "ok"
    );
}
