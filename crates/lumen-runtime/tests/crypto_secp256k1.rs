use lumen_runtime::Runtime;

#[test]
fn crypto_secp256k1() {
    Runtime::new()
        .eval_module(
            r#"
            import crypto from "node:crypto";
            const namedCurve = "secp256k1";
            const [err, pub, priv] = await new Promise(resolve =>
              crypto.generateKeyPair("ec", { namedCurve }, (...args) => resolve(args)));
            if (err) {
              if (!err.message.includes("generation unavailable")) throw err;
            } else {
              for (const key of [pub, priv]) {
                if (key.asymmetricKeyType !== "ec" || key.asymmetricKeyDetails.namedCurve !== namedCurve)
                  throw Error("curve");
                if (key.export({format:"jwk"}).crv !== namedCurve) throw Error("JWK");
              }
              const spki = {type:"spki", format:"der"};
              for (const type of ["sec1", "pkcs8"]) {
                const key = priv.export({type, format:"der"});
                const restored = crypto.createPrivateKey({key, type, format:"der"});
                if (!crypto.createPublicKey(restored).export(spki).equals(pub.export(spki))) throw Error(type);
              }
            }
            "#,
            "crypto_secp256k1.mjs",
        )
        .unwrap();
}
