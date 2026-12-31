use lumen_runtime::Runtime;

#[test]
fn padded_rsa_interoperates_with_node() {
    Runtime::new().eval_module(r#"
        import c from "node:crypto";
        // Disposable test key and reference outputs from Node.js 24.22.3.
        const key = c.createPrivateKey(`-----BEGIN RSA PRIVATE KEY-----
MIICXQIBAAKBgQDSWJ4MzsIey2a5le5LkYCjwBYAidPwxzrDEaaJR2ViUq0Agbdh
H8/U4N4KtLg8pbn4zowz9XDsgLccRtci+J037I2r9mMV6wVvq5RFoGpRB/3sCNd1
6poGP2k+JgshHUeGi5XA4pdlEecIKjEmtadMZ+UwTWkHYVT3Dsq35NuTaQIDAQAB
AoGBAKYSv15/U7Z6gzVdkdHqJDWlL/nm2AXPVq6y3difHQW/HsY6pC0zr6R0kfrD
6n4/npA5i2pui2S+z1Os/qimv4D7/6EnzO0olAy0OmGPLXaB+PlFE5kzWdsLPn7N
ZynPTEZ7Pk3i3pXLOYDs1lvu6xCDLm86f6o3oHNsuQ50YWwBAkEA9HSrMkYVyauG
cFTO7QXT4kDOlzLkAnLxhgfUqdbtkRMX+Sdg3XQce+ElrpazDU7+5OpAIw5JoFTo
yEkhA7dkgQJBANxHlU25NEAACGjN6La7ZM2s3v72+DyhpiqJqPPcLcbNjJTFu6M2
yI4IAGJOIeDmcC7GBvlQqNliHtgFQxS8GukCQQDZ07RRIf58K+mp4whYUJ8Ttyff
tytRu1bYVdX8WVZrtZXhIGPCMZrIEEHhpst6CnA7TzlDg5G72q1q+y79/scBAkBK
qiDbdXlWcCxpidHljmM+q+fyODgwJQKzzHFuJyWFC0spalSNoBYevmuS5rTpDHLe
B9V5UHPLK00VH8N7Fb9xAkA196fQYYVJQlMRP2Gr3xPsLEjKqTYlAOgP9y47RJt/
Ccr3gQxF+xeLn0IIzhivBfUIKXU5iymZprvqFLG22LVR
-----END RSA PRIVATE KEY-----
`);
        const ciphertext = Buffer.from("OtAZJe7r77jogdXi9ulEzwJl+vtZjtZwTByvHVM7RdctmBlOjsjp3Ze+0BtBLz7VGlEXG7SxyUFvyS/fM3WqzehI18XfAlPTJksa6/zPRJqZl6iImnLeEygoNPzbp5VsU+PKTfurB2xv7YZafoAbWc4BRHBVLRgJ4lKAMOWToS4=", "base64");
        const pss = Buffer.from("VRG88fekYgOWq1lhtiLbDQMmL3fiCWYIauJndGNeJ4qKmjeZYYDgG4UQmKQwFdqG4UxReNInDyUSz7CzlSLJYpq4YHrCRuvNNuxtpckXygB3zhKS6XJVRMMSwWlTsxODcOqfp4If8ai5M1cAQiabphxvt60I6K4JIdJVxgAxa8k=", "base64");
        const signature = Buffer.from("bJbr/AA5F9TbiMUpn9+HpwVSYVv5rCUGwb1CoH2mrOKvCWD/wdZm7a541H0xzsvJi7NIuQeek/b1mxrbjjfEkK47dxCYkcRzwyM1q+6X8AwsTf9jpI+dRh2QKOL103ovxGyP7sUZ9Jp7swTpCpaTZFXblnTyaSD1o0Begpmtb8I=", "base64");
        const recovered = Buffer.from("Ejsr7cpwLFTsrGIbUUj1m+dsHU236LHJRxehBwCA763DIZMmXnHj+r1EAEy3c1+eLynmsGBTkUQEUeREOtHPddCSSXTvYnXnt3PgeFnrtzNS+1xcHqcH7CTm/DGdHOcxbDU4fRC1VFwVi4sPO9OGu8CPRtmpO/Q6R/ts0ghR6hE=", "base64");
        const pub = c.createPublicKey(key);
        const msg = Buffer.from("lumen");
        const oaep = {oaepHash:"sha256", oaepLabel:Buffer.from([1,0,2])};
        const decrypt = data => c.privateDecrypt({key,...oaep}, data);
        if (!decrypt(ciphertext).equals(msg)) throw Error("Node OAEP");
        if (!decrypt(c.publicEncrypt({key:pub,...oaep}, msg)).equals(msg)) throw Error("OAEP round trip");
        let failures = 0;
        try { c.privateDecrypt({key,oaepHash:"sha256"}, ciphertext); } catch { failures++; }
        const encrypted = c.publicEncrypt({key:pub,padding:c.constants.RSA_PKCS1_PADDING}, msg);
        try { c.privateDecrypt({key,padding:c.constants.RSA_PKCS1_PADDING}, encrypted); }
        catch (e) { if (e.name === "TypeError") failures++; }
        if (failures !== 2) throw Error("padding errors");
        if (!c.privateEncrypt(key,msg).equals(recovered) || !c.publicDecrypt(pub,recovered).equals(msg))
            throw Error("PKCS1 recovery");
        if (!c.sign("sha256",msg,key).equals(signature) || !c.verify("sha256",msg,pub,signature))
            throw Error("PKCS1 signature");
        const padding = c.constants.RSA_PKCS1_PSS_PADDING;
        const verify = (sig,saltLength) => c.verify("sha256",msg,{key:pub,padding,saltLength},sig);
        if (!verify(pss,12) || !verify(pss,undefined) || verify(pss,13)) throw Error("Node PSS");
        const signed = c.sign("sha256",msg,{key,padding});
        if (!verify(signed,94)) throw Error("PSS default maximum salt");
        signed[0] ^= 1;
        if (verify(signed,undefined)) throw Error("modified PSS");
    "#, "rsa.mjs").unwrap();
}

#[test]
fn finite_field_keys_and_primes() {
    Runtime::new().eval_module(r#"
        import c from "node:crypto";
        // Public value from Node.js 24.22.3 with a fixed test exponent.
        const group = c.getDiffieHellman("modp14");
        const modp = c.createDiffieHellman(group.getPrime(), 2);
        modp.setPrivateKey(Buffer.alloc(32, 7));
        if (modp.getPublicKey("base64") !== "eu2g4PG+R13pJ787MZPPde/BF71dpmhUC4ko2CUNIndQQ9fkKd6HGbpn/7YMTULXOXrAhpxt4OI/3nUzFPuqbfISxcVh9iaWTPZclD+iXouYtC/TAbphX6lIAwXB+IJsxYGS49ATnOlxoAiAjQTyKdtsHvZF3CK4RjH5HoXnlY8xy73f3ZuShSSOymZ0l+bl2WP36LA7NA2LbaGv4rhVEqt8iNQDXccFchRUQ9694zpKhEJaDzrO9u6FVVpJ/4inAuqiWxkcbjJUGEdy9G7OI38jnjiWGImkLs9XqMiyvlP6ynQJ4HQgSbFFGBfrniuID+kACM8czWkx9iApv/gVGw==")
            throw Error("Node MODP14 public key");
        const a = c.createDiffieHellman(Buffer.from([1,7]), 2);
        const b = c.createDiffieHellman(a.getPrime(), 2);
        a.setPrivateKey(Buffer.from([2]));
        b.setPrivateKey(Buffer.from([3]));
        if (a.computeSecret(b.getPublicKey(),undefined,"hex") !== "0040") throw Error("DH width");
        if (!b.computeSecret(a.generateKeys()).equals(a.computeSecret(b.generateKeys()))) throw Error("DH");
        const d = c.createDiffieHellman(a.getPrime(), 2);
        if (!d.generateKeys().equals(d.generateKeys())) throw Error("DH key reuse");
        let rejected = 0;
        for (const peer of ["00","01","0106"]) {
            try { a.computeSecret(peer,"hex"); } catch { rejected++; }
        }
        if (rejected !== 3) throw Error("DH peer validation");
        const prime = c.generatePrimeSync(17);
        if (!(prime instanceof ArrayBuffer) || prime.byteLength !== 3 || !c.checkPrimeSync(prime))
            throw Error("prime format");
        let invalid = 0;
        try { c.checkPrimeSync(-7n); } catch (e) { if (e.name === "RangeError") invalid++; }
        try { c.checkPrimeSync(7n,{checks:-1}); } catch (e) { if (e.name === "RangeError") invalid++; }
        if (invalid !== 2 || !c.checkPrimeSync(17n,{checks:10})) throw Error("prime options");
        if (c.checkPrimeSync(1n) || c.checkPrimeSync(Buffer.from([9])))
            throw Error("non-primes");
        const safe = c.generatePrimeSync(16,{safe:true,bigint:true});
        if (!c.checkPrimeSync(safe) || !c.checkPrimeSync((safe-1n)/2n)) throw Error("safe prime");
    "#, "numbers.mjs").unwrap();
}
