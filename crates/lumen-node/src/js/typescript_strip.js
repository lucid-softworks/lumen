// Keep option access and sourceURL coercion in JavaScript for node:module.
{
  const strip = __node.stripTypeScript;
  function stripTypeScriptTypes(code, options = {}) {
    if (typeof code !== "string") throw new TypeError('The "code" argument must be of type string');
    if (options == null || typeof options !== "object") throw new TypeError('The "options" argument must be of type object');
    if (options.mode !== undefined && options.mode !== "strip") throw new TypeError("Only TypeScript strip mode is supported");
    if (options.sourceMap) throw new TypeError("sourceMap is not available in TypeScript strip mode");
    let result = strip(code);
    if (options.sourceUrl !== undefined) result += `\n\n//# sourceURL=${String(options.sourceUrl)};`;
    return result;
  }

  Object.defineProperty(globalThis, "__lumenStripTypeScriptTypes", {
    value: stripTypeScriptTypes, configurable: true,
  });
}
