//! A `Hash` or `Hmac` takes no more data after `digest()`, as in Node.

use lumen_runtime::{Completion, Runtime};

#[test]
fn a_finished_hash_rejects_more_work() {
    let source = r#"
        const assert = require('node:assert');
        const crypto = require('node:crypto');
        const finalized = { name: 'Error', code: 'ERR_CRYPTO_HASH_FINALIZED', message: 'Digest already called' };
        // SHA-256 keeps native state. The others collect their input in JS.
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
