// Run the same file with each CLI. Each line reports elapsed milliseconds per batch.
const crypto = require("node:crypto");
const block = Buffer.alloc(1024, 97);
const other = Buffer.from(block);
const pair = crypto.generateKeyPairSync("x25519");
function measure(name, count, operation) {
  operation();
  const start = performance.now();
  for (let i = 0; i < count; i++) operation();
  console.log(name, performance.now() - start);
}
measure("md5", 3, () => crypto.hash("md5", block));
measure("sha1", 3, () => crypto.hash("sha1", block));
measure("sha256", 100, () => crypto.hash("sha256", block));
measure("sha512", 100, () => crypto.hash("sha512", block));
measure("hmac", 10, () => crypto.createHmac("sha256", "key").update(block).update(block).digest());
measure("pbkdf2", 1, () => crypto.pbkdf2Sync("password", "salt", 100, 32, "sha256"));
measure("hkdf", 5, () => crypto.hkdfSync("sha256", block, "salt", "info", 64));
measure("equal", 10, () => crypto.timingSafeEqual(block, other));
measure("x25519", 3, () => crypto.diffieHellman(pair));
