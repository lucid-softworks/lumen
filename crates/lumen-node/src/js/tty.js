// node:tty stream classes over lumen's process streams. The runtime is pipe-backed, so terminal
// capability methods are functional but consistently report a non-TTY environment.
{
  const { Readable, Writable } = __builtins.get("stream");

  function ReadStream(fd = 0) {
    if (!(this instanceof ReadStream)) return new ReadStream(fd);
    Readable.call(this, {});
    this.fd = Number(fd);
    this.isTTY = false;
    this.isRaw = false;
    this._input = process.stdin;
    this._wired = false;
  }
  defineMethods(ReadStream, class extends Readable {
    _wire() {
      if (this._wired) return;
      this._wired = true;
      const input = this._input;
      if (input && typeof input.on === "function") {
        input.on("data", chunk => this.push(chunk));
        input.on("end", () => this.push(null));
        input.on("error", error => this.destroy(error));
      }
    }
    on(event, listener) { if (event === "data" || event === "readable") this._wire(); return super.on(event, listener); }
    addListener(event, listener) { return this.on(event, listener); }
    setRawMode(mode) { this.isRaw = !!mode; return this; }
  });

  function WriteStream(fd = 1) {
    if (!(this instanceof WriteStream)) return new WriteStream(fd);
    Writable.call(this, {});
    this.fd = Number(fd);
    this.isTTY = false;
    this.columns = 80;
    this.rows = 24;
    this._target = this.fd === 2 ? process.stderr : process.stdout;
  }
  defineMethods(WriteStream, class extends Writable {
    _write(chunk, _encoding, callback) {
      try { this._target.write(chunk); callback(); } catch (error) { callback(error); }
    }
    clearLine(_direction, callback) { if (callback) queueMicrotask(callback); return true; }
    clearScreenDown(callback) { if (callback) queueMicrotask(callback); return true; }
    cursorTo(_x, _y, callback) { if (typeof _y === "function") callback = _y; if (callback) queueMicrotask(callback); return true; }
    moveCursor(_dx, _dy, callback) { if (callback) queueMicrotask(callback); return true; }
    getColorDepth() { return 1; }
    hasColors() { return false; }
    getWindowSize() { return [this.columns, this.rows]; }
  });

  __builtins.set("tty", { isatty: () => false, ReadStream, WriteStream });
}
