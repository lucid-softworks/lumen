use lumen_runtime::Runtime;

#[test]
fn crypto_native_aead() {
    Runtime::new()
        .eval_module(
            r#"
            import crypto from "node:crypto";
            // Ciphertext and tags generated independently with Node.
            for (const [name, size, hex, tag] of [
                ["chacha20-poly1305",32,"8e799e42e2839fb503418dd9e2b9d71db9855b35ba9a","71fb6be8be5e6404ff466c31f5a151a4"],
                ["aes-128-ccm",16,"397d4536d6f715e1dc4f64a05e6e19e5ce794aaf334b","fd8a7ace8109f0ec9e2c22e7ca63b512"],
                ["aes-256-ocb",32,"eb0a2d2216e3e833cd141e2d9eed6c154715159db0a7","c895a5bcc96d5b1d32424aaec917a4ab"]
            ]) {
                if (!crypto.getCiphers().includes(name)) continue;
                const key = Buffer.alloc(size, 1), iv = Buffer.alloc(12, 2);
                const options = {authTagLength: 16};
                const cipher = crypto.createCipheriv(name, key, iv, options);
                cipher.setAAD(Buffer.from("aad"), {plaintextLength: 22});
                const encrypted = Buffer.concat([cipher.update("hello world 1234567890"), cipher.final()]);
                if (encrypted.toString("hex") !== hex || cipher.getAuthTag().toString("hex") !== tag)
                    throw Error(name + " encryption");
                function decrypt(mac) {
                    const decipher = crypto.createDecipheriv(name, key, iv, options);
                    decipher.setAuthTag(mac);
                    decipher.setAAD(Buffer.from("aad"), {plaintextLength: 22});
                    return Buffer.concat([decipher.update(encrypted), decipher.final()]).toString();
                }
                if (decrypt(Buffer.from(tag, "hex")) !== "hello world 1234567890") throw Error("decrypt");
                let rejected = false;
                try { decrypt(Buffer.alloc(16)); } catch { rejected = true; }
                if (!rejected) throw Error("accepted invalid tag");
            }
            "#,
            "crypto_native_aead.mjs",
        )
        .unwrap();
}
