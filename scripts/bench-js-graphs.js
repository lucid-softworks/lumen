// Run with Node, Bun, or the release lumen shell. Report elapsed milliseconds
// and verify final positions and retained lists against Node 24.22.3.
// These timings are independent of the pinned eight-workload suite.
function layout(count, iterations) {
  const nodes = [], edges = [];
  for (let i = 0; i < count; i++) {
    nodes.push({
      x: (i * 7919) % 1024, y: (i * 2897) % 768,
      vx: 0, vy: 0, pinned: i % 53 === 0,
    });
    if (i) edges.push({ a: nodes[i], b: nodes[(i - 1) >> 1], length: 30 });
    if (i > 3) edges.push({ a: nodes[i], b: nodes[i - 3], length: 15 });
  }
  for (let t = 0; t < iterations; t++) {
    const strength = 0.0625 * (1 - t / iterations);
    for (let j = 0; j < edges.length; j++) {
      const e = edges[j], a = e.a, b = e.b;
      const dx = b.x - a.x, dy = b.y - a.y;
      const distance = Math.sqrt(dx * dx + dy * dy);
      if (distance === 0) continue;
      const scale = strength * (distance - e.length) / distance;
      const fx = dx * scale, fy = dy * scale;
      a.vx += fx;
      a.vy += fy;
      b.vx += -fx;
      b.vy += -fy;
    }
    for (let i = 0; i < nodes.length; i++) {
      const n = nodes[i];
      if (!n.pinned) {
        n.vx *= 0.8;
        n.vy *= 0.8;
        n.x += n.vx;
        n.y += n.vy;
      }
    }
  }
  return nodes.map(n => [Math.round(n.x * 1000), Math.round(n.y * 1000)]).join("|");
}

// Rebuild a linked task list on every edit. Keep a bounded undo history,
// then traverse all retained lists to verify that collection preserved them.
function revision(count, offset) {
  const tasks = [];
  for (let i = 0; i < count; i++) {
    tasks.push({ id: i + offset, prev: null, next: null, group: null });
  }
  for (let i = 0; i < count; i++) {
    const task = tasks[i];
    task.prev = tasks[(i + count - 1) % count];
    task.next = tasks[(i + 1) % count];
    task.group = tasks[i >> 4];
  }
  return tasks;
}

function edit(rounds, count, keep) {
  const history = [];
  let checksum = 0;
  for (let i = 0; i < rounds; i++) {
    const tasks = revision(count, i);
    checksum += tasks[i % count].group.id;
    history[i % keep] = tasks;
  }
  for (let i = 0; i < history.length; i++) {
    const tasks = history[i];
    for (let j = 0; j < tasks.length; j++) {
      const task = tasks[j];
      if (task.next.prev !== task || task.prev.next !== task) throw Error("Broken task links");
      checksum += task.id + task.group.id;
    }
  }
  return checksum;
}

function measure(name, run, expected) {
  const start = Date.now();
  const result = run();
  const elapsed = Date.now() - start;
  let checksum = result;
  if (typeof result === "string") {
    checksum = 0;
    for (let i = 0; i < result.length; i++) {
      checksum = (Math.imul(31, checksum) + result.charCodeAt(i)) | 0;
    }
  }
  if (checksum !== expected) throw Error(name + " produced " + checksum);
  console.log(name, elapsed, checksum);
}

measure("layout", () => layout(512, 512), 1876885276);
measure("short-history", () => edit(192, 4096, 2), 20958144);
measure("long-history", () => edit(192, 4096, 56), 573918144);
