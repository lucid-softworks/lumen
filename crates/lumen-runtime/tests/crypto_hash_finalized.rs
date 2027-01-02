//! A `Hash` or `Hmac` takes no more data after `digest()`, as in Node.

use lumen_runtime::{Completion, Runtime};

#[test]
fn a_finished_hash_rejects_more_work() {
    let source = r#"
        const assert = require('node:assert');
        const crypto = require('node:crypto');
        const finalized = { name: 'Error', code: 'ERR_CRYPTO_HASH_FINALIZED', message: 'Digest already called' };
        for (const algorithm of ['md5', 'sha1', 'sha256', 'sha384', 'sha512']) {
            const hash = crypto.createHash(algorithm).update('a');
            const copy = hash.copy();
            assert.strictEqual(hash.digest('hex'), crypto.hash(algorithm, 'a'));
            assert.throws(() => hash.update('b'), finalized);
            assert.throws(() => hash.digest(), finalized);
            assert.throws(() => hash.copy(), finalized);
            // A copy taken before digest() is still open.
            assert.strictEqual(copy.update('b').digest('hex'), crypto.hash(algorithm, 'ab'));

            const hmac = crypto.createHmac(algorithm, 'key').update('a');
            assert.strictEqual(hmac.digest().length, crypto.hash(algorithm, 'a', 'buffer').length);
            assert.throws(() => hmac.update('b'), finalized);
            // Only Hmac answers a second digest(), with an empty result.
            assert.strictEqual(hmac.digest('hex'), '');
            assert.strictEqual(hmac.digest().length, 0);
            assert.ok(Buffer.isBuffer(hmac.digest('buffer')));
        }
    "#;
    if let Completion::Throw { name, message } = Runtime::new().eval(source).unwrap() {
        panic!("{name}: {message}");
    }
}

#[test]
fn streaming_digests_and_kdfs_match_node() {
    let source = r#"
        const assert = require("node:assert");
        const c = require("node:crypto");
        // Node.js 26.15.1. Both the key and the message cross block boundaries.
        const expected = {
          md5: "6c2b612718c78382ba889356245d3058",
          sha1: "78c804d0a9d790efb7cd2ce165e0349a4f8e841b",
          sha256: "f4750a002efdcfeecc6de6a797f3902a7ff302a9b41c23725783ed92107c608a",
          sha512: "9b4ca73abafb06aa1be96ddc074838f08b2bd6847027a3b1e32227f1e30ee35851fe420d360a87bb07efac86382c7973231dcde118d1d2664043c26c147ab95b",
          sha384: "0abca145061b076c4f5ffc1d535673abc8e122c6e3cea536dcb47a5f39ebe543a460ae4e3f413d338c0a900057fd5a07",
          "sha512-224": "38793235293f9b5c86f768652805afb04efc5068ef2682ef86a018ef",
          "sha512-256": "b7abc5ec3329a7dcaf6b30c36fc50b732af48347556f85344c09338f2d3d8ff9",
        };
        for (const alg of c.getHashes()) {
          const key = Buffer.alloc(150, 97);
          const chunk = Buffer.alloc(130, 98).subarray(2);
          const mac = c.createHmac(alg, key);
          key.fill(0);
          mac.update(chunk.subarray(0, 55)).update(chunk.subarray(55));
          const hash = c.createHash(alg).update(chunk);
          const copy = hash.copy();
          chunk.fill(0);
          assert.strictEqual(mac.update("b").digest("hex"), expected[alg]);
          assert.strictEqual(hash.digest("hex"), c.hash(alg, Buffer.alloc(128, 98)));
          assert.strictEqual(copy.update("b").digest("hex"), c.hash(alg, Buffer.alloc(129, 98)));
        }
        const pb = c.pbkdf2Sync("pass", "salt", 3, 35, "sha256");
        assert.ok(Buffer.isBuffer(pb));
        assert.strictEqual(pb.toString("hex"), "f6894ed57d9dd8af049e92fc99c15263cc9b6e4283d0ddd4fe543fd7773e3d642a5877");
        const hk = c.hkdfSync("sha256", "pass", "", "info", 35);
        assert.ok(hk instanceof ArrayBuffer);
        assert.strictEqual(Buffer.from(hk).toString("hex"), "6ddae6e8906b101268b08fdc8bbe3e0bd4119160d953655082aa7a07d4341b99448760");
        assert.throws(() => c.pbkdf2Sync("p", "s", 0, 1, "sha256"), {code:"ERR_OUT_OF_RANGE"});
        assert.throws(() => c.hkdfSync("sha256", "", "", "", 8161), {code:"ERR_CRYPTO_INVALID_KEYLEN"});
        assert.ok(c.timingSafeEqual(new DataView(hk, 1, 2), Buffer.from(hk).subarray(1, 3)));
        assert.ok(!c.timingSafeEqual(pb, hk));
        assert.throws(() => c.timingSafeEqual(pb, pb.subarray(1)), {code:"ERR_CRYPTO_TIMING_SAFE_EQUAL_LENGTH"});
    "#;
    if let Completion::Throw { name, message } = Runtime::new().eval(source).unwrap() {
        panic!("{name}: {message}");
    }
}
