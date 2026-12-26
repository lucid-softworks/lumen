# Lint

`lumen lint` checks source files without executing them. Native checks use Lumen's parser, a source-preserving token index and lexical binding analysis. They run in Rust and require no JavaScript engine startup. The command shares the CLI's JSON reader and adds no Cargo or npm dependencies.

```sh
lumen lint src
lumen lint -f json --max-warnings 0 src tests
lumen lint -D no-debugger -W no-console 'src/**/*.{js,ts}'
lumen lint --stdin-filename example.ts - < example.ts
lumen lint --fix src
lumen lint --import-plugin -D import/no-duplicates -D import/no-mutable-exports src
lumen lint --node-plugin --promise-plugin -D node/no-sync -D promise/always-return src
lumen lint --vitest-plugin -D vitest/prefer-strict-equal tests
lumen lint --react-perf-plugin -D react_perf/jsx-no-new-array-as-prop src
lumen lint --nextjs-plugin -D nextjs/no-typos pages
lumen lint --jest-plugin -D jest/no-focused-tests tests
lumen lint --rules
```

With no paths, scanning starts in the working directory. Supported extensions are `.js`, `.cjs`, `.mjs`, `.jsx`, `.ts`, `.cts`, `.mts` and `.tsx`. The walker skips dependency directories, version control metadata and symlinks. It supports a subset of ignore patterns from `.gitignore` and `.eslintignore`, including wildcards and negation. Use `--threads N` to cap parallel file checks.

A successful check exits with 0. Errors or more than `--max-warnings N` warnings give 1. CLI, configuration, file or plugin failures give 2. `--fix` applies supported non-overlapping edits once and checks the edited text again before writing. Edits sharing a boundary conflict. Diagnostics for unapplied edits retain their original file positions. Review resulting changes, especially in typed files. Standard input is read-only.

## Project configuration

Lumen reads `.oxlintrc.json` in the working directory and discovers nested project configs. A nested config replaces its parent unless it explicitly extends that parent. Use `--disable-nested-config` for one root project, `-c path/to/config.json` for an explicit file or `--no-config-lookup` to skip automatic loading. Use `--debug files` to list selected paths without running plugins. There is one lint command. The defaults target Oxlint's ordinary, non-type-aware checks.

```json
{
  "ignorePatterns": ["build/**"],
  "rules": { "no-debugger": "error", "no-unused-vars": "warn" },
  "overrides": [
    { "files": ["**/*.test.ts"], "rules": { "no-debugger": "off" } }
  ]
}
```

JSON comments, relative `extends` arrays, `overrides` with `files` and `excludeFiles`, native rule levels, `jsPlugins`, plugin options and settings are supported. Nested override patterns are relative to the nested project directory. Command-line levels (`-A`, `-W`, `-D`) take precedence. Use `--no-inline-config` to ignore suppression comments.

Rule options include `no-console` method allow lists, `max-params` limits, `eqeqeq` modes and null handling, `no-useless-rename` exclusions and `no-unused-vars` options for arguments, caught errors and ignore patterns. The `object-shorthand` rule supports `always`, `never`, `properties`, `methods`, `consistent` and `consistent-as-needed`. Its `methodsIgnorePattern` option and parameter property exceptions for `no-param-reassign` use Lumen's ECMAScript regex engine. The optional `no-undef` check recognizes explicit globals and selected names from browser, Node, worker and test environments.

The import plugin checks static module declarations, re-exports, dynamic imports and CommonJS calls. For example, `import/no-duplicates` groups imports by module and import attributes, while `no-duplicate-imports` supports `includeExports` and `allowSeparateTypeImports`. Import analysis is per file. It does not resolve a project dependency graph or detect cycles. Duplicate import fixes can combine declarations and move specifiers. Review changes in modules with side effects.

Use `--fix-suggestions` to include supported suggestions such as removing a debugger statement or replacing a run of spaces in a regex with a quantifier. Use `--fix-dangerously` only if you intend to review edits that may change behavior, such as strict equality conversions. The default `--fix` keeps those edits separate.

The React performance rules check JSX props for arrays, objects, functions and JSX values created inside a component. Use `nativeAllowList` to exempt selected native element attributes. The Next.js rules use file paths such as `app/`, `pages/api/` and `pages/_document.js` when checking components, imports and page exports. For example, `--fix-suggestions` enables corrections for misspelled Next.js data export names. Project routing and component analysis are approximate.

TypeScript checks include directive comments, imports, generic constraints, enums, literal types and constructor parameter properties. The `typescript/no-explicit-any` rule accepts `fixToUnknown` and `ignoreRestArgs`. The `typescript/ban-ts-comment` rule supports minimum description lengths and `descriptionFormat` patterns through Lumen’s regular expression engine. For enum initializers the CLI suggests the member index. Review suggested edits before adopting them, especially when existing enum members use explicit values.

## JavaScript plugins

**Plugins execute with the permissions of the Lumen process.** Inspect the config and plugins before linting an unfamiliar checkout. For trusted projects, keep using installed plugin packages or relative modules. For example, a project that already has `eslint-plugin-no-only-tests` installed can use this configuration.

```json
{
  "jsPlugins": ["eslint-plugin-no-only-tests"],
  "rules": { "no-only-tests/no-only-tests": ["error", { "fix": true }] }
}
```

The host resolves ES modules and CommonJS through Lumen. It starts the interpreter only when a configured plugin rule is active and reuses a realm across files with the same overrides. Plugin files run serially. The bridge supports `create`, `createOnce`, `before`, `after`, basic selectors and exit visitors, source text, locations, tokens, comments, reports and range-based edits. It translates JavaScript UTF-16 offsets to byte ranges and rejects malformed edits.

## Current limits

This is experimental. The 301 native checks include 300 Oxlint 1.99.0 rule IDs and a legacy `no-extra-semi` check. All 96 default non-type-aware Oxlint IDs are present. Matching names do not establish identical behavior. Oxlint lists 889 rules in that release. Type-aware analysis, many optional rules, many native rule options and fixes, TypeScript config modules and some project settings remain unsupported. Some settings are ignored. Unsupported native rule names or options can produce configuration errors.

Plain JavaScript uses Lumen's syntax parser. TypeScript and JSX use structural checks with limited syntax validation. Scope, control-flow and regex analysis are approximate. False positives and missed diagnostics are possible.

The [Oxlint plugin API](https://oxc.rs/docs/guide/usage/linter/js-plugins) is only partially implemented. The bridge constructs a limited ESTree representation for programs, identifiers, literals, imports, declarations, simple calls and member access. Complex expressions and parent links can differ. Plugins that require full scope analysis, parser services or unsupported visitors may fail. A configuration group can load plugins from one config directory. Check results on your own project before using the command in CI.

See the [benchmark procedure](benchmarks/lint.md) and [upstream compatibility results](benchmarks/lint-compat.md) for reproduction and comparison criteria.
