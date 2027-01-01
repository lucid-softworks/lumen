// Run with each CLI in alternating order. Exclude startup and input preparation.
const binary = "a\xffbc".repeat(512);
const encoded = btoa(binary);
const encoder = new TextEncoder();
const dest = new Uint8Array(2048);
const text = "a€😀".repeat(512);

function measure(name, fn, iterations, expected) {
  fn();
  const start = performance.now();
  let sum = 0;
  for (let i = 0; i < iterations; i++) sum += fn();
  const elapsed = performance.now() - start;
  if (sum !== iterations * expected) throw Error(name + " returned an unexpected length");
  console.log(name, elapsed);
}

measure("btoa", () => btoa(binary).length, 3, 2732);
measure("atob", () => atob(encoded).length, 3, 2048);
measure("encodeInto", () => encoder.encodeInto(text, dest).read, 10, 1024);
