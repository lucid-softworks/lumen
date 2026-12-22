// Synchronous Node API over the same native SQLite handles as bun:sqlite.
// Keep Node's result shapes and statement lifetime separate from Bun's API.
const { Database } = __builtins.get("bun:sqlite");
const token = Symbol("statement");
function row(value) {
  return value === null ? undefined : Object.assign(Object.create(null), value);
}

class StatementSync {
  #statement;
  constructor(key, statement) {
    if (key !== token) throw new TypeError("Illegal constructor");
    this.#statement = statement;
  }
  get sourceSQL() { return this.#statement._sql; }
  #checkBindings(params) {
    // Bun ignores extra bindings on parameterless statements. Node must reject
    // them before stepping, even for statements that return no rows.
    if (!params.length || this.#statement.paramsCount !== 0) return;
    const arg = params[0];
    if (params.length === 1 && arg !== null && typeof arg === "object" &&
        !ArrayBuffer.isView(arg) && !(arg instanceof ArrayBuffer) && !Object.keys(arg).length) return;
    throw new Error("column index out of range");
  }
  run(...params) { this.#checkBindings(params); return this.#statement.run(...params); }
  get(...params) { this.#checkBindings(params); return row(this.#statement.get(...params)); }
  all(...params) { this.#checkBindings(params); return this.#statement.all(...params).map(row); }
  *iterate(...params) {
    this.#checkBindings(params);
    for (const value of this.#statement.iterate(...params)) yield row(value);
  }
  setReadBigInts(enabled) { this.#statement.safeIntegers(enabled); }
}

class DatabaseSync {
  #db;
  #path;
  #options;
  #allowExtension;
  constructor(path, options = {}) {
    if (typeof path !== "string") throw new TypeError("Expected a SQLite path");
    this.#path = path;
    this.#options = options;
    this.#allowExtension = Boolean(options.allowExtension);
    if (options.open !== false) this.open();
  }
  get isOpen() { return !!this.#db; }
  #connection() {
    if (!this.#db) throw new Error("database is not open");
    return this.#db;
  }
  open() {
    if (this.#db) throw new Error("database is already open");
    const opts = this.#options;
    const db = new Database(this.#path, opts.readOnly ? { readonly: true } : undefined);
    if (opts.enableForeignKeyConstraints !== false) db.exec("PRAGMA foreign_keys = ON");
    this.#db = db;
  }
  exec(sql) { this.#connection().exec(sql); }
  prepare(sql) { return new StatementSync(token, this.#connection().prepare(sql)); }
  enableLoadExtension(allow) {
    this.#connection();
    if (typeof allow !== "boolean") {
      const err = new TypeError('The "allow" argument must be a boolean.');
      err.code = "ERR_INVALID_ARG_TYPE";
      throw err;
    }
    if (!allow) return;
    if (!this.#allowExtension) {
      const err = new Error(
        "Cannot enable extension loading because it was disabled at database creation.",
      );
      err.code = "ERR_INVALID_STATE";
      throw err;
    }
    throw new Error("Enabling extension loading is not supported on DatabaseSync.");
  }
  close() {
    this.#connection().close();
    this.#db = undefined;
  }
}
__builtins.set("sqlite", { DatabaseSync, StatementSync });
