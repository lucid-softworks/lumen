// Standalone correctness-checked workloads for Node, Bun and the release shell.
// Each printed time is in milliseconds. These do not enter the engine score.
function Entry(id, name, parent) {
  this.id = id;
  this.name = name;
  this.parent = parent;
  this.next = null;
  this.hidden = false;
  this.depth = 0;
}

function records() {
  const names = ["root", "key", "data", "user", "body", "links", "name"];
  let total = 0;
  for (let j = 0; j < 500; j++) {
    const root = new Entry(j, "root", null);
    let p = root;
    for (let i = 1; i < 512; i++) {
      p.next = new Entry(i, names[i % names.length], root);
      p = p.next;
    }
    for (let q = root.next; q; q = q.next) {
      if (!q.hidden) total += q.id + q.parent.id + q.name.length;
    }
  }
  return total;
}

function Row(key, value) {
  this.key = key;
  this.old = value;
  this.current = value;
  this.dirty = false;
}

function edits() {
  let total = 0;
  for (let j = 0; j < 500; j++) {
    const rows = [];
    for (let i = 0; i < 512; i++) rows.push(new Row(i, { value: i + j }));
    for (let i = 0; i < rows.length; i++) {
      const row = rows[i];
      if (row.current !== row.old) throw Error("Lost original value");
      if (i % 4 === 0) {
        row.current = { value: row.old.value + 1 };
        row.dirty = true;
      }
      total += row.current.value + row.old.value + (row.dirty ? 1 : 0);
    }
  }
  return total;
}

function Stats() {
  this.count = 0;
  this.sum = 0;
  this.squares = 0;
  this.weight = 0;
}

Stats.prototype.add = function (v, w) {
  this.count = this.count + 1;
  this.sum = this.sum + w * v;
  this.squares = this.squares + w * v * v;
  this.weight = this.weight + w;
};

function aggregate() {
  const bins = [];
  for (let i = 0; i < 200; i++) bins.push(new Stats());
  for (let i = 0; i < 1500000; i++) bins[(i * 13) % 200].add(i % 113, i % 4 + 1);
  return hash(bins.map(b => [b.count, b.sum, b.squares, b.weight]).join("|"));
}

function Particle(x, y, dx, dy) {
  this.x = x;
  this.y = y;
  this.dx = dx;
  this.dy = dy;
  this.heat = 1;
}

Particle.prototype.step = function (dt) {
  this.x = this.x + this.dx * dt;
  this.y = this.y + this.dy * dt;
  this.heat = this.heat * 0.999;
};

function particles() {
  const points = [];
  for (let i = 0; i < 1024; i++) points.push(new Particle(i, 10 - i, i % 4 - 2, i % 9 - 4));
  for (let j = 0; j < 1300; j++) {
    for (let i = 0; i < points.length; i++) points[i].step(0.25);
  }
  return hash(points.map(p => [p.x, p.y, Math.round(p.heat * 10000)]).join("|"));
}

function hash(text) {
  let result = 0;
  for (let i = 0; i < text.length; i++) {
    result = (Math.imul(result, 31) + text.charCodeAt(i)) | 0;
  }
  return result;
}

function measure(name, run, expected) {
  const samples = [];
  for (let i = 0; i < 4; i++) {
    const start = Date.now();
    const result = run();
    samples.push(Date.now() - start);
    if (result !== expected) throw Error(name + " produced " + result);
  }
  console.log(name, expected, samples.join(","));
}

measure("records", records, 130177250);
measure("edits", edits, 258688000);
measure("aggregate", aggregate, 1806827968);
measure("particles", particles, 102931791);
