// Standalone application workloads. Include construction and inspection of
// the resulting data in the timed interval. Each batch has live inputs.
function appendSamples(window, first, count, limit) {
  for (let i = 0; i < count; i++) {
    const sample = ((first + i) * 37 + 19) & 1023;
    const item = { value: sample, next: null };
    window.tail.next = item;
    window.tail = item;
    window.sum = window.sum + sample;
    window.length++;
    if (window.length > limit) {
      window.sum = window.sum - window.head.value;
      window.head = window.head.next;
      window.length--;
    }
  }
  return window.sum;
}

function telemetry(batches) {
  const window = { head: { value: 0, next: null }, tail: null, sum: 0, length: 1 };
  window.tail = window.head;
  let checksum = 0;
  for (let i = 0; i < batches; i++) {
    checksum = (checksum + appendSamples(window, i * 256, 128 + (i & 127), 256)) | 0;
  }
  let sum = 0, count = 0, last;
  for (let p = window.head; p; p = p.next) {
    sum += p.value;
    count++;
    last = p;
  }
  if (sum !== window.sum || count !== 256 || last !== window.tail) throw Error('Broken sample window');
  return checksum;
}

// Round-robin scheduling with a variable work budget. The cursor changes
// between calls. Final counters are read through a separate link to the ring.
function Workers(n) {
  this.first = { id: 0, used: 0, next: null };
  let tail = this.first;
  for (let i = 1; i < n; i++) {
    tail.next = { id: i, used: 0, next: null };
    tail = tail.next;
  }
  tail.next = this.first;
  this.cursor = this.first;
}
Workers.prototype.dispatch = function (budget, seq) {
  let cost = 0;
  while (cost < budget) {
    const worker = this.cursor;
    const units = 1 + ((worker.id + seq) & 7);
    worker.used = worker.used + units;
    cost = cost + units;
    this.cursor = worker.next;
  }
  return cost;
};
function schedule(batches) {
  const pool = new Workers(47);
  let spent = 0;
  for (let i = 0; i < batches; i++) spent += pool.dispatch(768 + (i & 255), i);
  let checksum = pool.cursor.id, p = pool.first;
  for (let i = 0; i < 47; i++) {
    if (p.id !== i) throw Error('Broken worker ring');
    spent -= p.used;
    checksum = (checksum * 31 + p.used) | 0;
    p = p.next;
  }
  if (spent !== 0 || p !== pool.first) throw Error('Incorrect allocation');
  return checksum;
}
function measure(name, run, expected) {
  const start = Date.now();
  const result = run(12000);
  console.log(name, Date.now() - start, result);
  if (result !== expected) throw Error('Incorrect checksum');
}
measure('telemetry', telemetry, 1570903552);
measure('dispatch', schedule, -904714759);
