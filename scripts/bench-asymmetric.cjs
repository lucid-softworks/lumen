// Milliseconds per warmed batch. Run with the same build profile on both revisions.
const c = require("node:crypto");
const { publicKey, privateKey } = c.generateKeyPairSync("rsa", { modulusLength: 1024 });
const data = Buffer.from("lumen");
function measure(name, count, op) {
  op();
  const start = performance.now();
  for (let i = 0; i < count; i++) op();
  console.log(name, performance.now() - start);
}
measure("oaep", 3, () => c.privateDecrypt(privateKey, c.publicEncrypt(publicKey, data)));
measure("pss", 3, () => {
  const padding = c.constants.RSA_PKCS1_PSS_PADDING;
  const sig = c.sign("sha256", data, { key: privateKey, padding });
  if (!c.verify("sha256", data, { key: publicKey, padding }, sig)) throw Error("PSS");
});
const dh = c.getDiffieHellman("modp14");
dh.generateKeys();
const peer = c.getDiffieHellman("modp14").generateKeys();
measure("modp14", 1, () => dh.computeSecret(peer));
measure("check", 3, () => c.checkPrimeSync((1n << 127n) - 1n));
measure("generate", 3, () => c.generatePrimeSync(128));
