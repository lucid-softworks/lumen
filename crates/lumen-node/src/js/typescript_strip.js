// Location-preserving TypeScript erasure for node:module.stripTypeScriptTypes(). This deliberately
// handles only erasable syntax. Constructs that need emitted JavaScript are rejected, as Node's
// strip mode does, and uncertain syntax is rejected instead of being rewritten incorrectly.
{
  const idStart = ch => /[A-Za-z_$]/.test(ch || "");
  const idPart = ch => /[A-Za-z0-9_$]/.test(ch || "");

  function syntaxError(message) {
    const error = new SyntaxError(message);
    error.code = "ERR_UNSUPPORTED_TYPESCRIPT_SYNTAX";
    return error;
  }

  function lexicalMask(source) {
    const mask = new Uint8Array(source.length);
    for (let i = 0; i < source.length;) {
      const ch = source[i];
      if (ch === "'" || ch === '"' || ch === "`") {
        const quote = ch;
        mask[i++] = 1;
        while (i < source.length) {
          mask[i] = 1;
          if (source[i] === "\\") {
            if (++i < source.length) mask[i++] = 1;
          } else if (source[i++] === quote) break;
        }
      } else if (ch === "/" && source[i + 1] === "/") {
        mask[i++] = mask[i++] = 2;
        while (i < source.length && source[i] !== "\n" && source[i] !== "\r") mask[i++] = 2;
      } else if (ch === "/" && source[i + 1] === "*") {
        mask[i++] = mask[i++] = 2;
        while (i < source.length) {
          mask[i] = 2;
          if (source[i] === "*" && source[i + 1] === "/") {
            mask[i + 1] = 2;
            i += 2;
            break;
          }
          i++;
        }
      } else i++;
    }
    return mask;
  }

  function blankRange(chars, start, end) {
    for (let i = start; i < end; i++) if (chars[i] !== "\n" && chars[i] !== "\r") chars[i] = " ";
  }

  function skipSpace(source, i) {
    while (i < source.length && /\s/.test(source[i])) i++;
    return i;
  }

  // Skip comments but keep quoted module specifiers and literal types visible.
  function skipTrivia(source, mask, i) {
    while (i < source.length && (mask[i] === 2 || /\s/.test(source[i]))) i++;
    return i;
  }

  function previousToken(source, mask, i) {
    while (i > 0 && (mask[i - 1] === 2 || /\s/.test(source[i - 1]))) i--;
    if (!idPart(source[i - 1])) return source[i - 1];
    const end = i;
    while (idPart(source[i - 1])) i--;
    return source.slice(i, end);
  }

  function wordAt(source, mask, i) {
    if (mask[i] || !idStart(source[i]) || (i > 0 && idPart(source[i - 1]))) return null;
    let end = i + 1;
    while (idPart(source[end])) end++;
    return { value: source.slice(i, end), end };
  }

  function typeEnd(source, mask, start, stops) {
    let angle = 0, square = 0, paren = 0, brace = 0;
    for (let i = start; i < source.length; i++) {
      if (mask[i]) continue;
      const ch = source[i];
      if (ch === ">" && source[i - 1] === "=") continue;
      if (!angle && !square && !paren && !brace) {
        if (stops.includes(ch)) return i;
        if (ch === "=" && source[i + 1] === ">" && stops.includes("=>")) return i;
      }
      if (ch === "<") angle++;
      else if (ch === ">" && angle) angle--;
      else if (ch === "[") square++;
      else if (ch === "]" && square) square--;
      else if (ch === "(") paren++;
      else if (ch === ")") { if (paren) paren--; else if (!angle && !square && !brace && stops.includes(")")) return i; }
      else if (ch === "{") brace++;
      else if (ch === "}") { if (brace) brace--; else if (!angle && !square && !paren && stops.includes("}")) return i; }
    }
    return source.length;
  }

  function matching(source, mask, start, open, close) {
    let depth = 0;
    for (let i = start; i < source.length; i++) {
      if (mask[i]) continue;
      if (source[i] === open) depth++;
      else if (source[i] === close && --depth === 0) return i;
    }
    throw new SyntaxError(`Unterminated '${open}' in TypeScript source`);
  }

  // A module alias uses the same "as" token as a type assertion. Protect the
  // binding clause from the later passes, erasing only explicit type specifiers.
  function moduleClause(source, chars, mask, token) {
    const next = i => skipTrivia(source, mask, i);
    let i = next(token.end);
    if (token.value === "import") {
      const binding = wordAt(source, mask, i);
      if (binding) {
        const after = next(binding.end);
        const from = wordAt(source, mask, after);
        // In `import type from "m"` and `import type, { x } from "m"`,
        // `type` is the default binding. Leave `import type T from "m"` for erasure.
        if (source[after] === "," || (from && from.value === "from" && /["']/.test(source[next(from.end)]))) {
          mask.fill(1, i, binding.end);
        }
        if (source[after] !== ",") return;
        i = next(after + 1);
      }
    }
    if (source[i] === "*") {
      const alias = wordAt(source, mask, next(i + 1));
      if (alias && alias.value === "as") mask.fill(1, i, alias.end);
      return;
    }
    if (source[i] !== "{") return;
    const close = matching(source, mask, i, "{", "}");
    for (let start = next(i + 1); start < close;) {
      let end = start;
      while (end < close && (mask[end] || source[end] !== ",")) end++;
      const first = wordAt(source, mask, start);
      if (first && first.value === "type") {
        const name = wordAt(source, mask, next(first.end));
        if (name && name.value !== "as") blankRange(chars, start, end < close ? end + 1 : end);
      }
      start = next(end + 1);
    }
    mask.fill(1, i, close + 1);
  }

  function eraseDeclarations(source, chars, mask) {
    for (let i = 0; i < source.length;) {
      const token = wordAt(source, mask, i);
      if (!token) { i++; continue; }
      if (token.value === "import" || token.value === "export") moduleClause(source, chars, mask, token);
      if (["enum", "namespace"].includes(token.value)) throw syntaxError(`TypeScript ${token.value} declarations require transformation`);
      let start = i;
      let kind = token.value;
      let cursor = token.end;
      if (kind === "export") {
        cursor = skipSpace(source, cursor);
        const next = wordAt(source, mask, cursor);
        if (!next) { i = token.end; continue; }
        kind = next.value;
        cursor = next.end;
      }
      if (kind === "interface") {
        const open = source.indexOf("{", cursor);
        if (open < 0 || mask[open]) throw new SyntaxError("Invalid TypeScript interface declaration");
        const end = matching(source, mask, open, "{", "}") + 1;
        blankRange(chars, start, end);
        i = end;
      } else if (kind === "type") {
        // A value named type can itself be asserted (e.g. type as number).
        if (token.value !== "export") {
          const name = wordAt(source, mask, skipTrivia(source, mask, cursor));
          if (!name || !["=", "<"].includes(source[skipTrivia(source, mask, name.end)])) {
            i = cursor;
            continue;
          }
        }
        const end = typeEnd(source, mask, cursor, ";\n");
        blankRange(chars, start, end + (source[end] === ";" ? 1 : 0));
        i = end + 1;
      } else if (kind === "import") {
        const after = skipTrivia(source, mask, cursor);
        const next = wordAt(source, mask, after);
        if (next && next.value === "type") {
          const end = typeEnd(source, mask, next.end, ";\n");
          blankRange(chars, start, end + (source[end] === ";" ? 1 : 0));
          i = end + 1;
        } else i = token.end;
      } else i = token.end;
    }
  }

  function eraseAnnotation(source, chars, mask, colon, stops) {
    let start = colon;
    if (source[colon - 1] === "?") start--;
    const end = typeEnd(source, mask, colon + 1, stops);
    if (skipSpace(source, colon + 1) === end) throw new SyntaxError("Empty TypeScript type annotation");
    blankRange(chars, start, end);
    return end;
  }

  function eraseVariableAnnotations(source, chars, mask) {
    const pattern = /\b(?:const|let|var)\s+([A-Za-z_$][\w$]*)(\s*\?)?\s*:/g;
    let match;
    while ((match = pattern.exec(source))) {
      const colon = pattern.lastIndex - 1;
      if (mask[match.index] || mask[colon]) continue;
      eraseAnnotation(source, chars, mask, colon, "=,;\n");
    }
  }

  function eraseParameterList(source, chars, mask, open, close) {
    let depth = 0;
    let binding = true;
    for (let i = open + 1; i < close; i++) {
      if (mask[i]) continue;
      const ch = source[i];
      if ("([{<".includes(ch)) depth++;
      else if (")]}>".includes(ch) && depth) depth--;
      else if (depth) continue;
      else if (ch === ",") binding = true;
      else if (ch === "=" || (ch === "?" && source[skipTrivia(source, mask, i + 1)] !== ":")) binding = false;
      else if (ch === ":" && binding) i = eraseAnnotation(source, chars, mask, i, "=,)") - 1;
    }
  }

  const intrinsicTypes = new Set(["any", "bigint", "boolean", "const", "false", "never", "null",
    "number", "object", "string", "symbol", "this", "true", "undefined", "unknown", "void"]);

  // Only consume the arrow in a function type. In (T | U) => expr it
  // starts the body, whereas (arg: T | U) => V is part of the type.
  function startsParameterList(source, mask, open) {
    let i = skipTrivia(source, mask, open + 1);
    if (source[i] === ")" || source.startsWith("...", i)) return true;
    const name = wordAt(source, mask, i);
    if (name) i = name.end;
    else if (source[i] === "{") i = matching(source, mask, i, "{", "}") + 1;
    else if (source[i] === "[") i = matching(source, mask, i, "[", "]") + 1;
    else return false;
    return [":", "?", ",", ")", "="].includes(source[skipTrivia(source, mask, i)]);
  }

  // Assertions have no closing delimiter. Consume a type and leave the next
  // expression token alone, including operators on the same line.
  function expressionTypeEnd(source, mask, start) {
    const next = i => skipTrivia(source, mask, i);
    let i = next(start);
    let conditional = 0;
    for (;;) {
      const token = wordAt(source, mask, i);
      if (token) {
        i = token.end;
        if (["typeof", "keyof", "readonly", "unique", "asserts"].includes(token.value)) {
          i = next(i);
          continue;
        }
      } else if (source[i] === "(" || source[i] === "{" || source[i] === "[") {
        const close = source[i] === "(" ? ")" : source[i] === "{" ? "}" : "]";
        const open = i;
        i = matching(source, mask, i, source[i], close) + 1;
        const arrow = next(i);
        if (close === ")" && source.startsWith("=>", arrow) && startsParameterList(source, mask, open)) {
          i = next(arrow + 2);
          continue;
        }
      } else if (mask[i] === 1) {
        while (mask[i] === 1) i++;
      } else if (/[-.\d]/.test(source[i])) {
        const number = /^-?(?:0[xX][\da-fA-F_]+|0[bB][01_]+|0[oO][0-7_]+|(?:[\d_]+(?:\.[\d_]*)?|\.\d+)(?:[eE][+-]?[\d_]+)?)n?/.exec(source.slice(i));
        if (!number) return start;
        i += number[0].length;
      } else return start;
      for (;;) {
        const at = next(i);
        const ch = source[at];
        if (ch === "." && idStart(source[at + 1])) {
          i = wordAt(source, mask, at + 1).end;
        } else if (ch === "[") {
          i = matching(source, mask, at, "[", "]") + 1;
        } else if (ch === "<" && token && !intrinsicTypes.has(token.value) && source[at + 1] !== "=" && source[at + 1] !== "<") {
          const close = typeEnd(source, mask, at + 1, ">;");
          if (source[close] !== ">") return i;
          i = close + 1;
        } else if (source.startsWith("is", at) && !idPart(source[at + 2])) {
          i = next(at + 2);
          break;
        } else if (source.startsWith("extends", at) && !idPart(source[at + 7])) {
          conditional++;
          i = next(at + 7);
          break;
        } else if (conditional && (ch === "?" || ch === ":")) {
          if (ch === ":") conditional--;
          i = next(at + 1);
          break;
        } else if ((ch === "|" || ch === "&") && source[at + 1] !== ch) {
          i = next(at + 1);
          break;
        } else return i;
      }
    }
  }

  // In a ? f() : x => x the arrow belongs to the alternate. A typed arrow
  // immediately after '?' still needs a separate ':' after its body.
  function canStartArrow(source, mask, open, arrow) {
    const before = previousToken(source, mask, open);
    if (before === "?") return source[typeEnd(source, mask, arrow + 2, "?:;,)}]")] === ":";
    if (!before || !idPart(before[0])) return before !== ")" && before !== "]";
    return ["async", "return", "yield", "default", "await"].includes(before);
  }

  function eraseFunctions(source, chars, mask) {
    for (let i = 0; i < source.length; i++) {
      if (mask[i] || source[i] !== "(") continue;
      const close = matching(source, mask, i, "(", ")");
      const after = skipTrivia(source, mask, close + 1);
      if (source[after] === ":") {
        // A call in a conditional can also be followed by a colon. A return
        // annotation must lead to a function body or an arrow.
        const end = expressionTypeEnd(source, mask, after + 1);
        if (end === after + 1) continue;
        const body = skipTrivia(source, mask, end);
        if (source[body] !== "{" && !(source.startsWith("=>", body) && canStartArrow(source, mask, i, body))) continue;
        blankRange(chars, after, end);
      } else if (source[after] !== "{" && !source.startsWith("=>", after)) continue;
      eraseParameterList(source, chars, mask, i, close);
      i = close;
    }
  }

  function eraseAssertions(source, chars, mask) {
    for (let i = 0; i < source.length;) {
      const token = wordAt(source, mask, i);
      if (!token || (token.value !== "as" && token.value !== "satisfies")) { i += token ? token.value.length : 1; continue; }
      // Contextual keywords can also be property names or callees.
      const before = previousToken(source, mask, i);
      if (!before || [".", "(", ",", "{", "=", "function", "return"].includes(before)) { i = token.end; continue; }
      const end = expressionTypeEnd(source, mask, token.end);
      if (end === token.end) { i = end; continue; }
      blankRange(chars, i, end);
      i = end;
    }
  }

  function stripTypeScriptTypes(code, options = {}) {
    if (typeof code !== "string") throw new TypeError('The "code" argument must be of type string');
    if (options == null || typeof options !== "object") throw new TypeError('The "options" argument must be of type object');
    if (options.mode !== undefined && options.mode !== "strip") throw new TypeError("Only TypeScript strip mode is supported");
    if (options.sourceMap) throw new TypeError("sourceMap is not available in TypeScript strip mode");
    const source = code;
    const chars = source.split("");
    const mask = lexicalMask(source);
    eraseDeclarations(source, chars, mask);
    eraseVariableAnnotations(source, chars, mask);
    eraseFunctions(source, chars, mask);
    eraseAssertions(source, chars, mask);
    let result = chars.join("");
    if (options.sourceUrl !== undefined) result += `\n\n//# sourceURL=${String(options.sourceUrl)};`;
    return result;
  }

  Object.defineProperty(globalThis, "__lumenStripTypeScriptTypes", {
    value: stripTypeScriptTypes, configurable: true,
  });
}
