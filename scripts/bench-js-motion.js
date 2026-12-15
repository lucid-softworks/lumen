// Classic script. Each stage inherits the state of the one before it.
// Print elapsed milliseconds and the final state checksum separately.
(function () {
  function advance(p, dt) {
    var drag = (p.material.drag + p.extra) * dt;
    p.vx -= drag * p.vx;
    p.vy += (9.8 - drag * p.vy) * dt;
    p.x += p.vx * dt;
    p.y += p.vy * dt;
    if (p.y > 200) {
      p.vy *= -0.95;
      p.y = 200;
    }
  }

  function update(a, b, t) {
    var dist = a.x - b.x, rate = (a.speed + b.speed) / 2;
    a.x += rate * t;
    a.health -= (dist * dist) / (100 + b.armor);
  }

  function project(r, m) {
    var x = m.xx * r.x + m.xy * r.y + m.dx;
    var y = m.yx * r.x + m.yy * r.y + m.dy;
    r.total += x * y;
  }

  var ps = [], mat = { drag: 0.023 }, matrix = { xx: 1.5, xy: 3, yx: 0.002, yy: 7, dx: 2, dy: 1 };
  for (let i = 0; i < 256; i++) {
    ps.push({
      x: i / 16, y: 0, vx: 1 + i / 50, vy: i, extra: i / 777, material: mat,
      speed: i / 7, health: 1000, armor: i % 16, total: 0
    });
  }
  for (var k = 0; k < 3; k++) {
    var start = Date.now();
    for (let tick = 0; tick < 5000; tick++) {
      for (let i = 0; i < ps.length; i++) {
        let p = ps[i];
        if (k === 0) advance(p, 0.016);
        else if (k === 1) update(p, ps[(i + 1) % 256], 0.012);
        else project(p, matrix);
      }
    }
    var sum = 0;
    for (var p of ps) sum += p.x + p.y + p.health + p.total;
    console.log(['motion', 'game', 'transform'][k], Date.now() - start, sum)
  }
})();
