// Classic script. Set rounds in a preceding script for shorter differential runs.
// Each checksum depends on the state after every step, including aliased updates.
(function (rounds) {
  function measure(name, step) {
    var sum = 0, start = Date.now();
    for (var tick = 0; tick < rounds; ++tick) {
      sum = (sum * 31 + step(tick)) | 0;
    }
    console.log(name, Date.now() - start, sum);
  }

  var particles = [], actors = [], sensors = [], rotors = [];
  for (var i = 0; i < 128; ++i) {
    var x = i * 7.15 - 400, y = (i * 29) % 113;
    particles.push(i % 3
      ? { x: x, y: y, vx: i / 37, vy: -i / 67 }
      : { id: i, y: y, x: x, vy: 1, vx: -1.5 });
    actors.push({ age: i, speed: 0.25 + i % 5, frames: 4 + i % 9, frame: 0 });
    sensors.push({ offset: x, gain: 1 + i / 100, reading: y, previous: 0 });
    rotors.push({ angle: x, speed: y / 1000, radius: i + 1 });
  }
  actors.push(actors[3]);
  measure("particle cells", function () {
    var hash = 0;
    for (var i = 0; i < particles.length; ++i) {
      var p = particles[i];
      p.vy += 0.015;
      p.x += p.vx;
      p.y += p.vy;
      if (p.y > 160 && p.vy > 0) p.vy *= -0.98;
      if (Math.abs(p.x) > 512) p.vx = -p.vx;
      hash ^= parseInt(p.x / 16) * 257 + parseInt(p.y / 16);
    }
    return hash;
  });
  measure("sprite updates", function () {
    var changes = 0;
    for (var i = 0; i < actors.length; ++i) {
      var a = actors[i];
      a.age += a.speed;
      var frame = parseInt(a.age / 6, 10) % a.frames;
      if (frame !== a.frame) {
        a.frame = frame;
        changes += frame + 1;
      }
    }
    return changes;
  });
  measure("sensor deltas", function (tick) {
    var total = 0;
    for (var i = 0; i < sensors.length; ++i) {
      var s = sensors[i];
      s.reading = (s.reading * 17 + tick) % 997;
      var sample = Number.parseInt(s.offset + s.gain * s.reading);
      total += Math.abs(sample - s.previous);
      s.previous = sample;
    }
    return total;
  });
  measure("rotating bounds", function () {
    var extent = 0;
    for (var i = 0; i < rotors.length; ++i) {
      var r = rotors[i];
      r.angle += r.speed;
      var x = r.radius * Math.cos(r.angle);
      var y = r.radius * Math.sin(r.angle);
      extent += Math.abs(x) + Math.abs(y);
    }
    return Math.round(extent);
  });
})(typeof rounds === "number" ? rounds : 5000);
