use std::{
    fs,
    path::PathBuf,
    process::{Command, Output},
    sync::atomic::{AtomicUsize, Ordering},
};

struct Project(PathBuf);
impl Project {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "lumen-lint-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
    fn put(&self, file: &str, content: &str) {
        let path = self.0.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }
    fn run(&self, args: &[&str], code: i32) -> String {
        let Output {
            status,
            stdout,
            stderr,
        } = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
            .current_dir(&self.0)
            .arg("lint")
            .args(args)
            .output()
            .unwrap();
        assert_eq!(
            status.code(),
            Some(code),
            "{args:?} stderr: {} stdout: {}",
            String::from_utf8_lossy(&stderr),
            String::from_utf8_lossy(&stdout)
        );
        String::from_utf8(stdout).unwrap()
    }
}
impl Drop for Project {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn cli_reports_diagnostics_without_running_project_code() {
    let p = Project::new();
    p.put("src/a.ts", "export const x = (n: number) => n === NaN;");
    p.put("src/b.js", "throw new Error('do not run this');\n");
    p.put(
        "src/more/c.jsx",
        "export const V = () => <div>debugger; // text</div>;",
    );
    p.put(
        "src/more/d.tsx",
        "export const el = <img title='debugger;' />;",
    );
    p.put("src/node_modules/dep/file.js", "debugger;");
    p.put("src/.gitignore", "dist/\n");
    p.put("src/dist/test.js", "debugger;");
    let first = p.run(&["--threads", "1", "src"], 0);
    assert_eq!(first, p.run(&["--threads", "3", "src"], 0));
    assert!(
        first.contains("use-isnan") && first.contains("Linted 4 files"),
        "{first}"
    );
    assert!(!first.contains("no-debugger"));
    let json = p.run(&["-f", "json", "-D", "use-isnan", "src/**/*.ts"], 1);
    assert!(
        json.contains("\"code\":\"eslint(use-isnan)\"") && json.contains("\"number_of_files\":1")
    );
    p.run(&["--max-warnings=0", "src"], 1);
    p.run(&["-A", "all", "--max-warnings=0", "src"], 0);
    p.run(&["--bad-flag"], 2);
    p.run(&["missing.js"], 2);
}
#[test]
fn lexical_context_and_inline_controls() {
    let p = Project::new();
    p.put(
        "a.js",
        r#"
// oxlint-disable-next-line no-debugger
debugger;
export const re = /debugger;[{}]/;
export const str = "debugger;";
export const tpl = `as text: debugger; ${(() => { debugger; return 0; })()}`;
export const obj = {debugger: true};
obj.debugger;
debugger; // eslint-disable-line no-debugger
"#,
    );
    let output = p.run(&["a.js"], 0);
    assert_eq!(output.matches("no-debugger").count(), 1, "{output}");
    assert_eq!(
        p.run(&["--no-inline-config", "a.js"], 0)
            .matches("no-debugger")
            .count(),
        3
    );
}
#[test]
fn js_typescript_scopes_and_fixes() {
    let p = Project::new();
    p.put("a.ts","export function f(x: number) { let a = x; let b = a; function set(){b = 2;} set(); return b; }");
    let out = p.run(&["--fix", "-W", "prefer-const", "a.ts"], 0);
    assert!(!out.contains("no-unused-vars"), "{out}");
    let result = fs::read_to_string(p.0.join("a.ts")).unwrap();
    assert!(result.contains("const a = x; let b = a;"), "{result}");
    p.run(&["--fix", "-W", "prefer-const", "a.ts"], 0);
    assert_eq!(result, fs::read_to_string(p.0.join("a.ts")).unwrap());
    p.put("bad.js", "const x = ;");
    p.run(&["--fix", "bad.js"], 1);
    assert_eq!(
        fs::read_to_string(p.0.join("bad.js")).unwrap(),
        "const x = ;"
    );
}
#[test]
fn typed_control_flow_and_object_diagnostics() {
    let p = Project::new();
    p.put("c.ts","export function f(n: number) { for (let i=0;i<n;i--) { debugger; } const x = {a:1, a:2}; return x; throw n; }");
    let out = p.run(&["c.ts"], 0);
    for id in [
        "no-dupe-keys",
        "for-direction",
        "no-debugger",
        "no-unreachable",
    ] {
        assert!(out.contains(id), "{out}")
    }
}
#[test]
fn plugin_alias_context_report_selector_and_unicode_fixes() {
    let p = Project::new();
    p.put("tools/rule.mjs",r#"export default {
      meta: { name: "eslint-plugin-tools" }, rules: {rename: {
        meta: {fixable:"code",messages:{bad:"Use {{replacement}}."}},
        create(context) { return {
          'Identifier[name="obsolete"]'(node) {
            if (context.sourceCode.getText(node)!=="obsolete") throw new Error("text mismatch");
            const replacement=context.options[0];
            context.report({node,messageId:"bad",data:{replacement},fix(f){return f.replaceText(node,replacement)}});
          }
        }}
      }}
    };"#);
    p.put("tools/.oxlintrc.json",r#"{"jsPlugins":[{"name":"team","specifier":"./rule.mjs"}],"rules":{"team/rename":["error","fresh"]}}"#);
    p.put(
        "src/input.js",
        "/*🌍*/ export const obsolete = 1;\nexport const x = obsolete;\n",
    );
    let args = ["-c", "tools/.oxlintrc.json", "-f", "json", "src"];
    let result = p.run(&args, 1);
    assert_eq!(result.matches("Use fresh.").count(), 2, "{result}");
    assert!(result.contains("\"offset\":22"), "{result}");
    p.run(&["-c", "tools/.oxlintrc.json", "--fix", "src"], 0);
    assert_eq!(
        fs::read_to_string(p.0.join("src/input.js")).unwrap(),
        "/*🌍*/ export const fresh = 1;\nexport const x = fresh;\n"
    );
}
#[test]
fn commonjs_package_plugin_and_exit_visitors() {
    let p = Project::new();
    p.put(
        "node_modules/eslint-plugin-guard/package.json",
        r#"{"name":"eslint-plugin-guard","main":"index.cjs"}"#,
    );
    p.put(
        "node_modules/eslint-plugin-guard/index.cjs",
        r#"module.exports={meta:{name:"eslint-plugin-guard"},rules:{guard:{create(ctx){
        let count = 0;
        return { 'CallExpression[callee.name="unsafe"]'(){count++}, 'Program:exit'(node){
            if(count)ctx.report({node,message:"unsafe calls: "+count})
        }}
    }}}}"#,
    );
    p.put(
        ".oxlintrc.json",
        r#"{"jsPlugins":["eslint-plugin-guard"],"rules":{"guard/guard":"warn"}}"#,
    );
    p.put("src/a.js", "unsafe();unsafe(1);");
    p.put("src/b.js", "safe();");
    let out = p.run(&["src"], 0);
    assert_eq!(out.matches("unsafe calls: 2").count(), 1, "{out}");
    assert_eq!(out.matches("guard/guard").count(), 1, "{out}");
}
#[test]
fn invalid_plugin_edits_never_modify_the_source() {
    let p = Project::new();
    p.put("rule.mjs",r#"export default {meta:{name:"bad"},rules:{range:{create(c){return { Program(node){c.report({node,message:"bad",fix:f=>f.removeRange([0,90000])})} }}}}}"#);
    p.put(
        ".oxlintrc.json",
        r#"{"jsPlugins":["./rule.mjs"],"rules":{"bad/range":"error"}}"#,
    );
    p.put("a.js", "export const x=1;");
    p.run(&["--fix", "a.js"], 2);
    assert_eq!(
        fs::read_to_string(p.0.join("a.js")).unwrap(),
        "export const x=1;"
    );
}

#[test]
fn once_hooks_can_skip_files_and_read_the_current_context() {
    let p = Project::new();
    p.put(
        "once.mjs",
        r#"export default {meta:{name:"team"},rules:{"calls":{createOnce(ctx) {
        let n=0;
        return {
            before(){ n=0; return !ctx.filename.endsWith("skip.js") },
            CallExpression(node){n++;},
            after(){ if(n)ctx.report({node:ctx.sourceCode.ast,message:"Calls: "+n}) }
        };
    }}}};"#,
    );
    p.put(
        ".oxlintrc.json",
        r#"{"jsPlugins":["./once.mjs"],"rules":{"team/calls":"warn"}}"#,
    );
    p.put("src/a.js", "f();g();");
    p.put("src/b.js", "f();");
    p.put("src/skip.js", "f();g();h();");
    let out = p.run(&["src"], 0);
    assert!(
        out.contains("Calls: 2") && out.contains("Calls: 1") && !out.contains("Calls: 3"),
        "{out}"
    );
}

#[test]
fn native_rules_distinguish_write_targets_from_property_reads() {
    let p = Project::new();
    p.put(
        "src/valid.js",
        r#"
export function assign(map, src, index) {
    const key = index;
    let value;
    [value] = src;
    map[key] = value;
    for (let i=0;i<index;i++) map[i]++;
    return map;
}
"#,
    );
    p.run(&["--deny-warnings", "src"], 0);
    p.put(
        "src/invalid.js",
        r#"
export class Derived extends Parent {
    constructor() {this.count=0;}
    set bad(v){this.count=v; return v;}
    method() {}
    method() {}
}
export function breakage(x){
    x.matchAll(/notGlobal/);
    fetch("/", {method:"GET", body:x});
    return x === {};
}
"#,
    );
    let out = p.run(&["--deny-warnings", "src"], 1);
    for id in [
        "no-this-before-super",
        "constructor-super",
        "no-setter-return",
        "no-dupe-class-members",
        "bad-match-all-arg",
        "no-invalid-fetch-options",
        "bad-object-literal-comparison",
    ] {
        assert!(out.contains(id), "{out}");
    }
}
#[test]
fn regression_safe_fixes_and_diagnostics() {
    let p = Project::new();
    let code = "export function f(src) { let a = 0; [a] = src; return a; }";
    p.put("edit.js", code);
    p.run(&["--fix", "-W", "prefer-const", "edit.js"], 0);
    assert_eq!(fs::read_to_string(p.0.join("edit.js")).unwrap(), code);
    p.put(
        "test.ts",
        "export enum T { One = 1, Other = 1 }\nexport const v = 1 as 1;\n",
    );
    let out = p.run(&["test.ts"], 0);
    assert!(
        out.contains("no-duplicate-enum-values") && out.contains("prefer-as-const"),
        "{out}"
    );
    p.run(&["--fix", "test.ts"], 0);
    assert!(fs::read_to_string(p.0.join("test.ts"))
        .unwrap()
        .contains("1 as const"));
}

#[test]
fn config_inheritance_file_filters_and_cli_precedence() {
    let p = Project::new();
    p.put("config/base.json", r#"{"rules":{"no-debugger":"error"}}"#);
    p.put(
        "config/one.json",
        r#"{"extends":["./base.json"],"rules":{"no-debugger":"warn"}}"#,
    );
    p.put(".oxlintrc.json",r#"{
      // The application allows debugger statements, tests do not.
      "extends":["./config/one.json"],
      "rules":{"no-debugger":"off"},
      "overrides":[{"files":["**/*.test.{js,ts}"],"excludeFiles":["**/fixture/**"],"rules":{"no-debugger":"error"}}]
    }"#);
    p.put(".gitignore", "src/build/\n");
    for name in [
        "src/app.js",
        "src/app.test.js",
        "src/test/app.test.ts",
        "src/fixture/a.test.js",
        "src/build/bad.test.js",
    ] {
        p.put(name, "debugger;")
    }
    let out = p.run(&["src"], 1);
    assert!(
        out.contains("Linted 4 files, 2 errors, 0 warnings"),
        "{out}"
    );
    assert!(out.contains("src/app.test.js") && out.contains("src/test/app.test.ts"));
    assert!(!out.contains("fixture") && !out.contains("bad.test.js"));
    p.run(&["-A", "no-debugger", "./src"], 0);
    assert!(p
        .run(&["--no-ignore", "src"], 1)
        .contains("Linted 5 files, 3 errors"));
    p.put("config/base.json", r#"{"extends":["./one.json"]}"#);
    p.run(&["src"], 2);
    p.run(&["--no-config-lookup", "src"], 0);
}
#[test]
fn plugin_overrides_and_nested_relative_modules() {
    let p = Project::new();
    p.put("cfg/check.mjs",r#"export default {meta:{name:"team"},rules:{test:{create(c){
        return {Identifier(node){if(node.name==="forbid")c.report({node,message:c.settings.message})}}
    }}}}"#);
    p.put(
        "cfg/base.json",
        r#"{"jsPlugins":["./check.mjs"],"rules":{"team/test":"off"}}"#,
    );
    p.put(".oxlintrc.json",r#"{"extends":["cfg/base.json"],"settings":{"message":"Use another name"},"overrides":[{"files":["**/*.test.js"],"rules":{"team/test":"error"}}]}"#);
    p.put("src/a.test.js", "export const forbid = 1;");
    p.put("src/a.js", "export const forbid = 2;");
    let out = p.run(&["src"], 1);
    assert!(
        out.contains("src/a.test.js")
            && !out.contains("src/a.js")
            && out.matches("Use another name").count() == 1,
        "{out}"
    );
    p.run(&["src", "-A", "team/test"], 0);
}

#[test]
fn import_selectors_comment_offsets_and_chained_members() {
    let p = Project::new();
    p.put("rules.mjs",r#"export default {meta:{name:"team"},rules:{guard:{create(c){
        return {
            'ImportDeclaration[source.value="legacy"]'(node) {
                const comments=c.sourceCode.getCommentsBefore(node);
                if (comments.length===1 && comments[0].value.trim()==="🚀" && node.specifiers[0].local.name==="renamed")
                    c.report({node:node.source,message:"legacy import"});
            },
            'MemberExpression[property.name="bad"]'(node){
                if(node.object.property.name==="deep" && node.parent.type==="CallExpression")
                    c.report({node,message:"deep access"});
            }
        }
    }}}}"#);
    p.put(
        ".oxlintrc.json",
        r#"{"jsPlugins":["./rules.mjs"],"rules":{"team/guard":"warn"}}"#,
    );
    p.put(
        "a.js",
        "// 🚀\r\nimport {old as renamed} from 'legacy';\r\nrenamed.deep.bad();",
    );
    let out = p.run(&["a.js"], 0);
    assert!(
        out.contains("legacy import") && out.contains("deep access"),
        "{out}"
    );
}

#[test]
fn default_rules_on_positive_and_negative_samples() {
    let p = Project::new();
    p.put(
        "bad.ts",
        r#"/// <reference path="defs.ts" />
export module M {}
export class D {constructor(public x: string) {this.x=x;}}
export interface D {new(): D;}
export {};
"#,
    );
    p.put("bad.cjs",r#"console.log("\8", /[😄]/, /(a)|(b)\1/);
label: for (;;) {break;}
function rec(x) { return rec(x); }
console.log(rec, new Array(4).map(() => 4), /^abc/.test(x), x < 5 && x > 10, x.length > 0 && x.some(Boolean));
async function go(){return Promise.all([await f(),g()])}
go();
"#);
    let out = p.run(&["bad.cjs", "bad.ts"], 0);
    for rule in [
        "triple-slash-reference",
        "prefer-namespace-keyword",
        "no-misused-new",
        "no-unnecessary-parameter-property-assignment",
        "no-unsafe-declaration-merging",
        "no-useless-empty-export",
        "no-nonoctal-decimal-escape",
        "no-misleading-character-class",
        "no-useless-backreference",
        "no-unused-labels",
        "only-used-in-recursion",
        "uninvoked-array-callback",
        "prefer-string-starts-ends-with",
        "const-comparisons",
        "no-useless-length-check",
        "no-await-in-promise-methods",
    ] {
        assert!(out.contains(rule), "missing {rule}: {out}");
    }
    p.put(
        "ok.js",
        r#"export function f(x) {
        outer: for (const y of x) { if (y) break outer; }
        return [/(a)\1/, /[😄]/u, /abc/.test(x), x < 5 && x > 1, x.length > 0 && x.every(Boolean)];
    }"#,
    );
    p.run(&["ok.js", "--deny-warnings"], 0);
    p.run(&["--oxlint"], 2);
}

#[test]
fn single_large_input_preserves_syntax_errors_and_determinism() {
    let p = Project::new();
    let code = "/* valid padding */\n".repeat(8000);
    for tail in ["debugger;", "debugger; const = ;"] {
        p.put("input.js", &format!("{code}{tail}"));
        let exit = if tail.contains("const") { 1 } else { 0 };
        let sequential = p.run(&["--threads", "1", "input.js"], exit);
        assert_eq!(sequential, p.run(&["--threads", "2", "input.js"], exit));
        assert_eq!(sequential.contains("no-debugger"), exit == 0);
    }
}

#[test]
fn parenthesized_base_conditional_spread_and_iterable_method() {
    let p = Project::new();
    p.put(
        "src/input.js",
        r#"
export class Widget extends (environment.Widget ?? Object) {}
export function combine(x, xs) {
    for(const entry of [...xs].sort()) consume(entry);
    return {...(typeof x === "string" ? {text:x} : x || {})};
}"#,
    );
    p.run(&["--deny-warnings", "src"], 0);
    p.put("src/pattern.js", r#"export const hit = /^a\*b/.test(s);"#);
    assert!(p
        .run(&["src"], 0)
        .contains("prefer-string-starts-ends-with"));
}

#[test]
fn configured_patterns_scopes_and_environment() {
    let p = Project::new();
    p.put(".oxlintrc.json",r#"{
      "env":{"browser":true},
      "globals":{"projectName":"readonly"},
      "rules":{
        "no-undef":"error",
        "no-unused-vars":["error",{"varsIgnorePattern":"^(tmp|scratch)","args":"all","argsIgnorePattern":"^ignored"}],
        "no-console":["error",{"allow":["info"]}],
        "eqeqeq":["error","always",{"null":"ignore"}]
      }
    }"#);
    p.put(
        "a.js",
        r#"
const scratch1 = 1;
export function f(first,ignoredLast,z) {
  console.info(projectName);
  console.warn(missing);
  return z == null || z == 1;
}
export function local(console){console.warn('ok')}
"#,
    );
    let out = p.run(&["a.js"], 1);
    assert_eq!(out.matches("no-console").count(), 1, "{out}");
    assert_eq!(out.matches("no-undef").count(), 1, "{out}");
    assert_eq!(out.matches("eqeqeq").count(), 1, "{out}");
    assert!(
        out.contains("Parameter 'first'") && out.contains("match /^ignored/"),
        "{out}"
    );
    assert_eq!(out.matches("no-unused-vars").count(), 1, "{out}");
    p.put(
        ".oxlintrc.json",
        r#"{"rules":{"no-unused-vars":["warn",{"varsIgnorePattern":"["}]}}"#,
    );
    p.run(&["a.js"], 2);
}

#[test]
fn opt_in_rules_and_reporting_formats() {
    let p = Project::new();
    p.put(".oxlintrc.json",r#"{"rules":{"max-params":["error",2],"no-eq-null":"error","no-duplicate-imports":"warn","default-case":"warn"}}"#);
    p.put(
        "a.js",
        r#"import {a} from "lib";
import {b} from "lib";
export function test(x,y,z){switch(x){case 1:break;} return y==null ? a : b(z);}"#,
    );
    let out = p.run(&["-f", "unix", "a.js"], 1);
    for id in [
        "max-params",
        "no-duplicate-imports",
        "default-case",
        "no-eq-null",
    ] {
        assert!(out.contains(id), "{out}")
    }
    assert!(out.contains("Maximum allowed is 2."));
    let out = p.run(&["-f", "github", "a.js"], 1);
    assert!(out.contains("::error file=a.js") && out.contains("title=eslint(no-eq-null)"));
    assert_eq!(p.run(&["--debug", "files", "."], 0), "a.js\n");
    p.run(&["--no-error-on-unmatched-pattern", "bad/**/*.js"], 0);
    let json = p.run(&["--rules", "-f", "json"], 0);
    assert!(json.contains(r#""value":"no-debugger","category":"correctness""#));
}

#[test]
fn fixes_preserve_comments_and_use_separate_suggestion_levels() {
    let p = Project::new();
    p.put(
        "x.js",
        "export function fn({x:x,y:/*note*/y}){if(Boolean(x)) debugger; return y;}",
    );
    p.run(&["--fix", "x.js"], 0);
    assert_eq!(
        fs::read_to_string(p.0.join("x.js")).unwrap(),
        "export function fn({x,y:/*note*/y}){if(x) debugger; return y;}"
    );
    p.run(&["--fix-suggestions", "x.js"], 0);
    assert_eq!(
        fs::read_to_string(p.0.join("x.js")).unwrap(),
        "export function fn({x,y:/*note*/y}){if(x) {} return y;}"
    );
}

#[test]
fn precision_and_expression_classification() {
    let p = Project::new();
    p.put(
        "a.js",
        r#"export const literal = 12300000000000000000000000;
export const big = 0x20000000000001;
export const decimal = 9007199254740.993e3;
export const overflow = 2e999;
export const safe= 9007199254740993n;
export const fallback = Number(source) ?? 0;
export const check = (v) => v === new Object();
export const prefix = !!source ? 1 : 2;
"#,
    );
    let out = p.run(&["a.js"], 0);
    assert_eq!(out.matches("no-loss-of-precision").count(), 3, "{out}");
    assert_eq!(
        out.matches("no-constant-binary-expression").count(),
        2,
        "{out}"
    );
    assert!(out.contains("no-extra-boolean-cast"), "{out}");
}

#[test]
fn nested_project_config_resolves_locally_and_respects_lookup_flags() {
    let p = Project::new();
    p.put(".oxlintrc.json", r#"{"rules":{"no-debugger":"error"}}"#);
    p.put(
        "packages/ui/.oxlintrc.json",
        r#"{
      "rules":{"no-console":"warn"},
      "ignorePatterns":["generated/"],
      "overrides":[{"files":["tests/**/*.js"],"rules":{"no-console":"off"}}]
    }"#,
    );
    p.put("packages/ui/src/main.js", "debugger;console.log(1);");
    p.put("packages/ui/tests/test.js", "console.log(2);");
    p.put("packages/ui/generated/file.js", "console.log(3);");
    let out = p.run(&["packages"], 0);
    assert!(
        out.contains("Linted 2 files, 0 errors, 2 warnings"),
        "{out}"
    );
    for args in [
        vec!["--disable-nested-config", "packages"],
        vec!["-c", ".oxlintrc.json", "packages"],
    ] {
        assert!(p
            .run(&args, 1)
            .contains("Linted 3 files, 1 errors, 0 warnings"));
    }
    assert!(p
        .run(&["--no-config-lookup", "packages"], 0)
        .contains("Linted 3 files, 0 errors, 1 warnings"));
    p.put(
        "packages/ui/.oxlintrc.json",
        r#"{"extends":["../../.oxlintrc.json"]}"#,
    );
    p.run(&["packages/ui/src/main.js"], 1);
    p.run(&["packages", "-A", "no-debugger"], 0);
}

#[test]
fn node_rules_use_lexical_bindings_and_fix_only_global_exports() {
    let p = Project::new();
    p.put("main.js","function local(exports, process, require) { exports = {}; require('fs'); return process.env; }\nexports = {};\nprocess.env.USER;\n");
    let result = p.run(
        &[
            "--node-plugin",
            "-A",
            "all",
            "-D",
            "node/no-exports-assign",
            "-D",
            "node/no-process-env",
            "-D",
            "node/global-require",
            "--fix",
            "-f",
            "json",
            "main.js",
        ],
        1,
    );
    assert_eq!(result.matches("node(").count(), 1, "{result}");
    assert!(result.contains("node(no-process-env)"));
    assert_eq!(fs::read_to_string(p.0.join("main.js")).unwrap(),"function local(exports, process, require) { exports = {}; require('fs'); return process.env; }\nmodule.exports = {};\nprocess.env.USER;\n")
}

#[test]
fn node_callback_options_and_process_allowlist() {
    let p = Project::new();
    p.put(
        ".oxlintrc.json",
        r#"{"plugins":["node"],"categories":{"correctness":"off"},"rules":{
        "node/handle-callback-err":["error","^(error|err)$"],
        "node/callback-return":["error",["finish"]],
        "node/no-process-env":["error",{"allowedVariables":["USER"]}],
        "node/no-sync":["error",{"allowAtRootLevel":true}]
    }}"#,
    );
    p.put("a.js","process.env.USER; fs.readFileSync(); function read(error){ if (ready) { finish(); } fs.readFileSync(); }");
    let out = p.run(&["-f", "json", "a.js"], 1);
    assert_eq!(out.matches("node(").count(), 3, "{out}");
    for rule in ["handle-callback-err", "callback-return", "no-sync"] {
        assert!(out.contains(rule), "{out}")
    }
}

#[test]
fn promise_fixes_respect_suggestion_level_and_shadowing() {
    let p = Project::new();
    p.put("a.js","new Promise.resolve(1).then(null, fail);\nfunction wrap(Promise){return new Promise.reject(2);}");
    let flags = [
        "--promise-plugin",
        "-A",
        "all",
        "-D",
        "promise/no-new-statics",
        "-D",
        "promise/prefer-catch",
        "a.js",
    ];
    let mut args = flags.to_vec();
    args.push("--fix");
    let out = p.run(&args, 1);
    assert!(out.contains("prefer-catch"), "{out}");
    assert!(fs::read_to_string(p.0.join("a.js"))
        .unwrap()
        .starts_with("Promise.resolve(1).then(null, fail)"));
    args.pop();
    args.push("--fix-suggestions");
    p.run(&args, 0);
    assert_eq!(
        fs::read_to_string(p.0.join("a.js")).unwrap(),
        "Promise.resolve(1).catch(fail);\nfunction wrap(Promise){return new Promise.reject(2);}"
    )
}

#[test]
fn promise_executor_distinguishes_conditional_and_exclusive_paths() {
    let p = Project::new();
    p.put(
        "a.ts",
        r#"new Promise((yes, no) => {
        if (failed) { no(reason); } else { yes(value); }
    });
    new Promise((yes, no) => {
        if (failed) { no(reason); }
        yes(value);
    });"#,
    );
    p.put(
        ".oxlintrc.json",
        r#"{"plugins":["promise"],"categories":{"correctness":"off"},"rules":{
        "promise/param-names":["error",{"resolvePattern":"^yes$","rejectPattern":"^no$"}],
        "promise/no-multiple-resolved":"error"
    }}"#,
    );
    let out = p.run(&["-f", "json", "a.ts"], 1);
    assert_eq!(out.matches("promise(").count(), 1, "{out}");
    assert!(out.contains("potentially resolved on line 5."), "{out}")
}

#[test]
fn optional_oxc_checks_and_comment_preserving_fixes() {
    let p = Project::new();
    p.put("src.ts","const enum X { A }\nconst /* keep */ enum Y { B }\nexport function read(){ return this?.[name]! }\nconst p = 3.14159;");
    let output = p.run(
        &[
            "-A",
            "all",
            "-D",
            "oxc/no-const-enum",
            "-D",
            "oxc/no-this-in-exported-function",
            "-D",
            "oxc/no-optional-chaining",
            "-D",
            "oxc/approx-constant",
            "--fix",
            "-f",
            "json",
            "src.ts",
        ],
        1,
    );
    assert_eq!(output.matches("oxc(").count(), 4, "{output}");
    assert!(fs::read_to_string(p.0.join("src.ts"))
        .unwrap()
        .starts_with("enum X { A }\nconst /* keep */ enum Y"));
}

#[test]
fn global_checks_and_condition_options_preserve_expression_boundaries() {
    let p = Project::new();
    p.put(
        ".oxlintrc.json",
        r#"{"categories":{"correctness":"off"},"rules":{
        "no-cond-assign":"error","use-isnan":["error",{"enforceForIndexOf":true}],
        "no-empty-function":["error",{"allow":["getters"]}],"radix":"error"
    }}"#,
    );
    p.put("a.ts","let sum=0; sum += x ? 1 : 2; class A {get x(): number {}} function test(Number,NaN){ Number.parseInt(x); a.indexOf(NaN); } a.indexOf(Number.NaN); parseInt(x, 37);");
    let output = p.run(&["-f", "json", "a.ts"], 1);
    assert_eq!(output.matches("eslint(").count(), 2, "{output}");
    assert!(
        output.contains("use-isnan") && output.contains("radix"),
        "{output}"
    );
}

#[test]
fn test_runners_match_imported_aliases_and_ignore_shadowed_expect() {
    let p = Project::new();
    p.put("sample.test.ts","import {expect as check} from 'vitest'; check(value).toEqual(2); function inner(expect){ expect(x).toEqual(y); }");
    p.put("production.js", "expect(value).toEqual(y);");
    let out = p.run(
        &[
            "--vitest-plugin",
            "-A",
            "all",
            "-D",
            "vitest/prefer-strict-equal",
            "-f",
            "json",
            ".",
        ],
        1,
    );
    assert_eq!(
        out.matches("vitest(prefer-strict-equal)").count(),
        1,
        "{out}"
    );
    assert!(out.contains("sample.test.ts"), "{out}")
}

#[test]
fn matcher_fixes_preserve_computed_names_comments_and_suggestion_levels() {
    let p = Project::new();
    p.put("sample.spec.js","expect(fn)['toBeCalledTimes'](/* keep, */1,); expect(arr.length).toBe(3); expect(x).toEqual(2);");
    p.run(
        &[
            "--vitest-plugin",
            "-A",
            "all",
            "-D",
            "vitest/prefer-called-once",
            "-D",
            "vitest/prefer-to-have-length",
            "-D",
            "vitest/prefer-strict-equal",
            "--fix",
            "sample.spec.js",
        ],
        1,
    );
    assert_eq!(fs::read_to_string(p.0.join("sample.spec.js")).unwrap(),"expect(fn)['toBeCalledOnce'](/* keep, */); expect(arr).toHaveLength(3); expect(x).toEqual(2);");
    p.run(
        &[
            "--vitest-plugin",
            "-A",
            "all",
            "-D",
            "vitest/prefer-called-times",
            "--fix",
            "sample.spec.js",
        ],
        1,
    );
    assert!(fs::read_to_string(p.0.join("sample.spec.js"))
        .unwrap()
        .contains("/* keep, */"));
}

#[test]
fn jest_prefixes_hooks_and_test_filtering() {
    let p = Project::new();
    p.put(
        ".oxlintrc.json",
        r#"{"plugins":["jest"],"categories":{"correctness":"off"},"rules":{
        "jest/no-hooks":["error",{"allow":["afterAll"]}],
        "jest/no-test-prefixes":"error","jest/no-focused-tests":"warn"
    }}"#,
    );
    p.put(
        "a.test.js",
        "beforeEach(setup); afterAll(cleanup); fit('x', testCase);",
    );
    let out = p.run(&["--fix", "-f", "json", "a.test.js"], 1);
    assert_eq!(out.matches("jest(").count(), 2, "{out}");
    assert!(
        out.contains("jest(no-hooks)") && out.contains("jest(no-focused-tests)"),
        "{out}"
    );
    assert_eq!(
        fs::read_to_string(p.0.join("a.test.js")).unwrap(),
        "beforeEach(setup); afterAll(cleanup); it.only('x', testCase);"
    );
}

#[test]
fn prefer_catch_preserves_parenthesized_second_argument() {
    let p = Project::new();
    p.put(
        "p.js",
        "task.then((null), (onError)); function run(undefined){task.then((undefined), fail)}",
    );
    p.run(
        &[
            "--promise-plugin",
            "-A",
            "all",
            "-D",
            "promise/prefer-catch",
            "--fix-suggestions",
            "p.js",
        ],
        1,
    );
    assert_eq!(
        fs::read_to_string(p.0.join("p.js")).unwrap(),
        "task.catch((onError)); function run(undefined){task.then((undefined), fail)}"
    );
}

#[test]
fn matcher_identifier_escapes_and_computed_boolean_suggestions() {
    let p = Project::new();
    p.put(
        "sample.test.ts",
        r#"expect(fn).toBeCalled\u0054imes(1); expect(user)["toBeTruthy"]();"#,
    );
    p.run(
        &[
            "--vitest-plugin",
            "-A",
            "all",
            "-D",
            "vitest/prefer-called-once",
            "-D",
            "vitest/prefer-strict-boolean-matchers",
            "--fix-suggestions",
            "sample.test.ts",
        ],
        0,
    );
    assert_eq!(
        fs::read_to_string(p.0.join("sample.test.ts")).unwrap(),
        r#"expect(fn).toBeCalledOnce(); expect(user)["toBe"](true);"#
    )
}

#[test]
fn mock_call_count_edit_keeps_explanatory_comments() {
    let p = Project::new();
    let src = "expect(fn.mock.calls).toHaveLength(/* keep this reason */ 1);";
    p.put("a.test.js", src);
    p.run(
        &[
            "--jest-plugin",
            "-A",
            "all",
            "-D",
            "jest/prefer-to-have-been-called-times",
            "--fix",
            "a.test.js",
        ],
        1,
    );
    assert_eq!(fs::read_to_string(p.0.join("a.test.js")).unwrap(), src)
}

#[test]
fn import_rules_distinguish_types_namespaces_and_reexports() {
    let p = Project::new();
    p.put(
        ".oxlintrc.json",
        r#"{"plugins":["import"],"categories":{"correctness":"off"},"rules":{
    "no-duplicate-imports":["error",{"includeExports":true,"allowSeparateTypeImports":true}],
    "import/no-namespace":["error",{"ignore":["*.css"]}],
    "import/max-dependencies":["error",{"max":1,"ignoreTypeImports":true}]
    }}"#,
    );
    p.put(
        "app.ts",
        r#"import type {Options} from 'lib';
import {run} from 'lib';
import * as styles from './styles.css';
export {start} from 'lib';"#,
    );
    let out = p.run(&["-f", "json", "app.ts"], 1);
    assert_eq!(
        out.matches("eslint(no-duplicate-imports)").count(),
        1,
        "{out}"
    );
    assert!(
        out.contains("'lib' export is duplicated") && out.contains("import(max-dependencies)"),
        "{out}"
    );
    assert!(!out.contains("import(no-namespace)"), "{out}");
    p.put(
        "app.ts",
        "import foo, * as ns from 'x'; import {bar} from 'x';",
    );
    let out = p.run(&["-f", "json", "app.ts"], 1);
    assert!(
        out.contains("import(no-namespace)") && !out.contains("eslint(no-duplicate-imports)"),
        "{out}"
    );
}

#[test]
fn import_duplicate_fix_is_atomic_and_respects_attributes_and_comments() {
    let p = Project::new();
    let args = [
        "--import-plugin",
        "-A",
        "all",
        "-D",
        "import/no-duplicates",
        "--fix",
        "app.ts",
    ];
    p.put(
        "app.ts",
        "import {x} from 'lib';\nimport {y} from 'lib';\nimport {z} from 'lib';\nuse(x,y,z);\n",
    );
    p.run(&args, 0);
    assert_eq!(
        fs::read_to_string(p.0.join("app.ts")).unwrap(),
        "import {x,y,z} from 'lib';\nuse(x,y,z);\n"
    );
    let separate="import {x} from 'lib' with {type:'json'}; import {y} from 'lib' with {type:'css'}; import type {Z} from 'lib';";
    p.put("app.ts", separate);
    p.run(&args, 0);
    assert_eq!(fs::read_to_string(p.0.join("app.ts")).unwrap(), separate);
    let comment = "import {x} from 'lib';\n// preserve this\nimport {y} from 'lib';";
    p.put("app.ts", comment);
    p.run(&args, 1);
    assert_eq!(fs::read_to_string(p.0.join("app.ts")).unwrap(), comment);
}

#[test]
fn imports_respect_dynamic_options_and_shadowed_require() {
    let p = Project::new();
    p.put(
        ".oxlintrc.json",
        r#"{"plugins":["import"],"categories":{"correctness":"off"},"rules":{
    "import/no-commonjs":"error","import/no-dynamic-require":["error",{"esmodule":true}],
    "import/no-nodejs-modules":["error",{"allow":["node:path"]}],
    "import/no-relative-parent-imports":"error"}}"#,
    );
    p.put("input.ts","function f(require){return require('local')} import('node:path'); import('../src'); import(name); const fs = require('node:fs');");
    let out = p.run(&["-f", "json", "input.ts"], 1);
    for rule in [
        "no-commonjs",
        "no-dynamic-require",
        "no-nodejs-modules",
        "no-relative-parent-imports",
    ] {
        assert_eq!(out.matches(&format!("import({rule})")).count(), 1, "{out}");
    }
}

#[test]
fn import_spacing_handles_crlf_and_comments() {
    let p = Project::new();
    p.put(
        ".oxlintrc.json",
        r#"{"plugins":["import"],"categories":{"correctness":"off"},"rules":{
    "import/newline-after-import":["error",{"considerComments":true}]}}"#,
    );
    p.put("app.ts", "import mod from 'm';\r\n// important\r\nmod();");
    p.run(&["--fix", "app.ts"], 0);
    assert_eq!(
        fs::read_to_string(p.0.join("app.ts")).unwrap(),
        "import mod from 'm';\r\n\r\n// important\r\nmod();"
    );
}

#[test]
fn import_empty_blocks_use_suggestion_for_runtime_side_effects() {
    let p = Project::new();
    p.put(
        "app.ts",
        "import {} from 'run';\nimport type {} from 'types';\nimport lib, {} from 'lib';",
    );
    let args = [
        "--import-plugin",
        "-A",
        "all",
        "-D",
        "import/no-empty-named-blocks",
        "app.ts",
    ];
    p.run(&[&args[..], &["--fix"]].concat(), 1);
    assert_eq!(
        fs::read_to_string(p.0.join("app.ts")).unwrap(),
        "import {} from 'run';\n\nimport lib from 'lib';"
    );
    p.run(&[&args[..], &["--fix-suggestions"]].concat(), 0);
    assert_eq!(
        fs::read_to_string(p.0.join("app.ts")).unwrap(),
        "\n\nimport lib from 'lib';"
    );
}

#[test]
fn import_type_edits_keep_runtime_and_type_bindings_separate() {
    let p = Project::new();
    p.put("app.ts", "import main, {type T as Ty, use} from 'lib';");
    let args = [
        "--import-plugin",
        "-A",
        "all",
        "-D",
        "import/consistent-type-specifier-style",
        "--fix",
        "app.ts",
    ];
    p.run(&args, 0);
    assert_eq!(
        fs::read_to_string(p.0.join("app.ts")).unwrap(),
        "import main, { use } from 'lib';\nimport type { T as Ty } from 'lib';"
    );
    p.put(
        ".oxlintrc.json",
        r#"{"plugins":["import"],"categories":{"correctness":"off"},"rules":{
    "import/consistent-type-specifier-style":["error","prefer-inline"]}}"#,
    );
    p.put("app.ts", "import type { A, /** doc */ B } from 'lib';");
    p.run(&["--fix", "app.ts"], 0);
    assert_eq!(
        fs::read_to_string(p.0.join("app.ts")).unwrap(),
        "import  { type A, /** doc */ type B } from 'lib';"
    );
}

#[test]
fn import_duplicate_fix_preserves_line_comments_and_final_newline() {
    let p = Project::new();
    p.put(
        "app.ts",
        "import { a, // attached\n} from 'lib';\nimport {b} from 'lib';",
    );
    p.run(
        &[
            "--import-plugin",
            "-A",
            "all",
            "-D",
            "import/no-duplicates",
            "--fix",
            "app.ts",
        ],
        0,
    );
    assert_eq!(
        fs::read_to_string(p.0.join("app.ts")).unwrap(),
        "import { a, // attached\nb\n} from 'lib';\n"
    );
}

#[test]
fn self_assignment_distinguishes_private_fields_and_destructuring() {
    let p = Project::new();
    p.put("app.ts", "class User { #id; set(id) {this.#id = id;} }");
    let args = ["-A", "all", "-D", "no-self-assign", "-f", "json", "app.ts"];
    p.run(&args, 0);
    p.put(
        "app.ts",
        "class User { #id; set() {this.#id = this.#id;} } [a,b]=[b,b]; ({x:y}={x:y});",
    );
    let out = p.run(&args, 1);
    assert_eq!(out.matches("eslint(no-self-assign)").count(), 3, "{out}");
}

#[test]
fn object_methods_preserve_generators_comments_and_lexical_this() {
    let p = Project::new();
    p.put(".oxlintrc.json",r#"{"categories":{"correctness":"off"},"rules":{"object-shorthand":["error","always",{"avoidExplicitReturnArrows":true,"methodsIgnorePattern":"^skip$"}]}}"#);
    p.put("a.ts","const x={ foo: foo, go: async function*() { /* keep */ yield 1; }, read: () => {return this.x}, skip: function() {} };");
    p.run(&["--fix", "a.ts"], 0);
    assert_eq!(fs::read_to_string(p.0.join("a.ts")).unwrap(),"const x={ foo, async *go() { /* keep */ yield 1; }, read: () => {return this.x}, skip: function() {} };");
}

#[test]
fn object_shorthand_never_excludes_destructuring_and_super() {
    let p = Project::new();
    p.put(
        ".oxlintrc.json",
        r#"{"categories":{"correctness":"off"},"rules":{"object-shorthand":["error","never"]}}"#,
    );
    p.put(
        "a.ts",
        "const { foo } = input; const copy={ foo, go() {}, read() { return super.read(); } };",
    );
    p.run(&["--fix", "a.ts"], 0);
    assert_eq!(fs::read_to_string(p.0.join("a.ts")).unwrap(),"const { foo } = input; const copy={ foo: foo, go: function() {}, read() { return super.read(); } };");
}

#[test]
fn parameter_writes_follow_patterns_and_configured_exceptions() {
    let p = Project::new();
    p.put(".oxlintrc.json",r#"{"categories":{"correctness":"off"},"rules":{"no-param-reassign":["error",{"props":true,"ignorePropertyModificationsForRegex":["^draft"]}],"no-plusplus":["error",{"allowForLoopAfterthoughts":true}]}}"#);
    p.put("a.ts","function f({name}, value, draftState){ name='';value.x+=2;draftState.x++;for(let i=0;i<2;i++){} }");
    let out = p.run(&["-f", "json", "a.ts"], 1);
    assert_eq!(out.matches("eslint(no-param-reassign)").count(), 2, "{out}");
    assert_eq!(out.matches("eslint(no-plusplus)").count(), 1, "{out}");
}

#[test]
fn regex_space_edits_require_suggestions_and_numeric_edits_respect_shadowing() {
    let p = Project::new();
    p.put("a.ts","const x=/[  ]a   b/; const n=Number.parseInt('AB',16); function f(parseInt){return parseInt('10',2)}");
    let args = [
        "-A",
        "all",
        "-D",
        "no-regex-spaces",
        "-D",
        "prefer-numeric-literals",
        "a.ts",
    ];
    p.run(&[&args[..], &["--fix"]].concat(), 1);
    let path = p.0.join("a.ts");
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        "const x=/[  ]a   b/; const n=0xAB; function f(parseInt){return parseInt('10',2)}"
    );
    p.run(&[&args[..], &["--fix-suggestions"]].concat(), 0);
    assert!(fs::read_to_string(path).unwrap().contains("/[  ]a {3}b/"));
}

#[test]
fn comments_bom_and_multiline_jsx_attributes() {
    let p = Project::new();
    p.put(".oxlintrc.json",r#"{"categories":{"correctness":"off"},"rules":{"unicode-bom":"error","no-multi-str":"error","no-inline-comments":"error","no-warning-comments":["error",{"location":"anywhere","terms":["revisit"]}],"max-lines":["error",{"skipComments":true,"max":3}]}}"#);
    p.put(
        "a.tsx",
        "\u{feff}const x=<h1 title=\"a\nb\"/>; // please revisit\n// body\n",
    );
    let out = p.run(&["--fix", "-f", "json", "a.tsx"], 1);
    assert_eq!(out.matches("eslint(").count(), 2, "{out}");
    assert!(
        out.contains("no-inline-comments") && out.contains("no-warning-comments"),
        "{out}"
    );
    assert!(fs::read_to_string(p.0.join("a.tsx"))
        .unwrap()
        .starts_with("const"));
}

#[test]
fn getter_descriptors_and_eval_aliases_resolve_lexically() {
    let p = Project::new();
    p.put(".oxlintrc.json",r#"{"env":{"browser":true},"categories":{"correctness":"off"},"rules":{"no-implied-eval":"error","getter-return":"error"}}"#);
    p.put("a.js","Object.defineProperty(app,'v',{ get: function (){} });function h(Object,setTimeout){Object.defineProperty(app,'v',{get(){}});setTimeout('ok');} const code='run()';window.setTimeout(code,1);");
    let out = p.run(&["-f", "json", "a.js"], 1);
    assert_eq!(out.matches("eslint(getter-return)").count(), 1, "{out}");
    assert_eq!(out.matches("eslint(no-implied-eval)").count(), 1, "{out}");
}

#[test]
fn react_performance_tracks_typed_bindings_and_jsx_in_props() {
    let p = Project::new();
    p.put(
        ".oxlintrc.json",
        r#"{"plugins":["react-perf"],"categories":{"correctness":"off"},"rules":{
        "react-perf/jsx-no-new-array-as-prop":"error",
        "react-perf/jsx-no-new-function-as-prop":"error",
        "react-perf/jsx-no-new-object-as-prop":["error",{"nativeAllowList":["style"]}],
        "react-perf/jsx-no-jsx-as-prop":"error"
    }}"#,
    );
    p.put("app.tsx",r#"
const shared = [];
function View(){
    const config: Config = {} satisfies Config;
    return <Card icon={<Logo colors={[]} />} items={shared} settings={config} onClick={() => render()}>
      <div style={{color:"red"}} />
    </Card>
}"#);
    let out = p.run(&["-f", "json", "app.tsx"], 1);
    for id in ["jsx", "new-array", "new-function", "new-object"] {
        assert_eq!(
            out.matches(&format!("react-perf(jsx-no-{id}-as-prop)"))
                .count(),
            1,
            "{out}"
        );
    }
    assert_eq!(out.matches("\"span\"").count(), 6, "{out}");
}

#[test]
fn next_page_export_suggestions_skip_api_and_non_pages() {
    let p = Project::new();
    let source = "export const getStaticpaths = async () => {};";
    let files = ["pages/index.tsx", "pages/api/index.tsx", "app/page.tsx"];
    for file in files {
        p.put(file, source);
    }
    let args = [
        "--nextjs-plugin",
        "-A",
        "all",
        "-D",
        "nextjs/no-typos",
        "-f",
        "json",
        ".",
    ];
    let out = p.run(&args, 1);
    assert_eq!(out.matches("next(no-typos)").count(), 1);
    p.run(&[&["--fix-suggestions"][..], &args[..]].concat(), 0);
    for (i, file) in files.iter().enumerate() {
        let text = fs::read_to_string(p.0.join(file)).unwrap();
        if i == 0 {
            assert_eq!(text, source.replace("getStaticpaths", "getStaticPaths"))
        } else {
            assert_eq!(text, source)
        }
    }
}

#[test]
fn next_document_import_aliases_and_font_placement() {
    let p = Project::new();
    p.put("pages/_document.js",r#"
import Document, {Head as PageHead} from 'next/document';
class Page extends Document {
    render(){return <PageHead><link href="https://fonts.googleapis.com/css?family=Open&display=swap" /><title>Title</title></PageHead>}
}
export default Page;"#);
    p.put(
        "pages/index.jsx",
        r#"export default () => <link href="https://fonts.googleapis.com/css?family=Open" />"#,
    );
    let out = p.run(
        &[
            "--nextjs-plugin",
            "-A",
            "all",
            "-D",
            "nextjs/no-page-custom-font",
            "-D",
            "nextjs/no-document-import-in-page",
            "-D",
            "nextjs/no-title-in-document-head",
            "-D",
            "nextjs/google-font-display",
            "-f",
            "json",
            "pages",
        ],
        1,
    );
    for id in [
        "no-page-custom-font",
        "no-title-in-document-head",
        "google-font-display",
    ] {
        assert_eq!(out.matches(&format!("next({id})")).count(), 1, "{out}");
    }
    assert_eq!(out.matches("\"code\"").count(), 3, "{out}");
}

#[test]
fn next_scripts_distinguish_deferred_and_duplicate_features() {
    let p = Project::new();
    p.put("app/layout.jsx",r#"import Loader from 'next/script';
export default function App(){return <>
  <script defer src="/bundle.js" />
  <script src="/other.js" />
  <Loader src="https://polyfill-fastly.net/v3/polyfill.js?features=Promise%2CWeakMap,custom" strategy="beforeInteractive"/>
  <Loader id="settings">{'settings()'}</Loader>
  <Loader>{'setup()'}</Loader>
</>}"#);
    let out = p.run(
        &[
            "--nextjs-plugin",
            "-A",
            "all",
            "-D",
            "nextjs/no-sync-scripts",
            "-D",
            "nextjs/inline-script-id",
            "-D",
            "nextjs/no-before-interactive-script-outside-document",
            "-D",
            "nextjs/no-unwanted-polyfillio",
            "-f",
            "json",
            "app",
        ],
        1,
    );
    assert!(
        out.contains("Promise, WeakMap are already shipped"),
        "{out}"
    );
    assert_eq!(out.matches("next(no-sync-scripts)").count(), 1, "{out}");
    assert_eq!(out.matches("next(inline-script-id)").count(), 1, "{out}");
    assert_eq!(out.matches("\"code\"").count(), 3, "{out}");
}

#[test]
fn typescript_comments_and_declaration_files() {
    let p = Project::new();
    p.put(".oxlintrc.json",r#"{"plugins":["typescript"],"categories":{"correctness":"off"},"rules":{
        "typescript/ban-ts-comment":["error",{"ts-expect-error":{"descriptionFormat":"^: TS\\d+ because .+$"}}],
        "typescript/triple-slash-reference":"error",
        "typescript/no-useless-empty-export":"error",
        "typescript/ban-tslint-comment":"error"
    }}"#);
    p.put("types.d.ts", "export type User = string; export {};");
    p.run(&["types.d.ts"], 0);
    p.put(
        "index.ts",
        r#"/// <reference types="api" />
import {fetch} from "api";
// @ts-expect-error: TS333 because old client
fetch();
// @ts-expect-error: unclear
fetch(1);
// tslint:disable-next-line
fetch(2);
"#,
    );
    let out = p.run(&["-f", "json", "--fix", "index.ts"], 1);
    assert_eq!(
        out.matches("typescript(ban-ts-comment)").count(),
        1,
        "{out}"
    );
    assert!(out.contains("typescript(triple-slash-reference)"));
    assert!(!fs::read_to_string(p.0.join("index.ts"))
        .unwrap()
        .contains("tslint:"));
}
#[test]
fn type_keyword_options_and_nested_tsx_generics() {
    let p = Project::new();
    p.put(
        ".oxlintrc.json",
        r#"{"plugins":["typescript"],"categories":{"correctness":"off"},"rules":{
        "typescript/no-explicit-any":["error",{"fixToUnknown":true,"ignoreRestArgs":true}],
        "typescript/no-unnecessary-type-constraint":"error",
        "typescript/no-wrapper-object-types":"error"
    }}"#,
    );
    p.put("view.tsx","const render = <T extends unknown>(...args: any[]) => <View />; const list: Array<any> = []; const values = { ctor: Number };");
    p.run(&["--fix-suggestions", "view.tsx"], 0);
    assert_eq!(fs::read_to_string(p.0.join("view.tsx")).unwrap(),"const render = <T,>(...args: any[]) => <View />; const list: Array<unknown> = []; const values = { ctor: Number };");
}
#[test]
fn type_import_suggestions_and_dynamic_require_allowlists() {
    let p = Project::new();
    p.put(
        ".oxlintrc.json",
        r#"{"plugins":["typescript"],"categories":{"correctness":"off"},"rules":{
        "typescript/no-import-type-side-effects":"error",
        "typescript/no-require-imports":["error",{"allow":["^local/"]}]
    }}"#,
    );
    p.put("api.ts","import { type Client, type Api as Public } from 'api';\nconst a = require('local/client');\nconst b = require(`local/${id}`);\n");
    let out = p.run(&["--fix-suggestions", "-f", "json", "api.ts"], 1);
    assert_eq!(
        out.matches("typescript(no-require-imports)").count(),
        1,
        "{out}"
    );
    assert!(fs::read_to_string(p.0.join("api.ts"))
        .unwrap()
        .starts_with("import type { Client, Api as Public }"));
}

#[test]
fn parameter_property_suggestions_preserve_prior_writes_and_branches() {
    let p = Project::new();
    p.put(
        "item.ts",
        r#"class Item {
  constructor(public age: number, public id: string, public title: string) {
    ++age;
    this.age = age;
    if (id) this.id = id; else {}
    this.title = "before";
    this.title = title;
  }
}"#,
    );
    let out = p.run(
        &[
            "--fix-suggestions",
            "-A",
            "all",
            "-D",
            "typescript/no-unnecessary-parameter-property-assignment",
            "-f",
            "json",
            "item.ts",
        ],
        1,
    );
    assert_eq!(
        out.matches("typescript(no-unnecessary-parameter-property-assignment)")
            .count(),
        1,
        "{out}"
    );
    let text = fs::read_to_string(p.0.join("item.ts")).unwrap();
    for part in [
        "this.age = age;",
        "if (id) {} else {}",
        "this.title = title;",
    ] {
        assert!(text.contains(part), "{text}")
    }
}

#[test]
fn touching_fixes_keep_unapplied_diagnostic_in_original_coordinates() {
    let p = Project::new();
    p.put("value.ts", "x!!!.prop;");
    let out = p.run(
        &[
            "--fix",
            "-A",
            "all",
            "-D",
            "typescript/no-extra-non-null-assertion",
            "-f",
            "json",
            "value.ts",
        ],
        1,
    );
    assert_eq!(
        fs::read_to_string(p.0.join("value.ts")).unwrap(),
        "x!!.prop;"
    );
    assert!(out.contains("\"offset\":2,"), "{out}");
}

#[test]
fn literal_annotations_and_enum_values_distinguish_runtime_expressions() {
    let p = Project::new();
    p.put(
        "ids.ts",
        "const name: 'me' = \"me\"; enum Id { User = 0xff, Admin = 255 } const ok = x < 3 > 3;",
    );
    let out = p.run(
        &[
            "--fix",
            "-A",
            "all",
            "-D",
            "typescript/no-duplicate-enum-values",
            "-D",
            "typescript/prefer-as-const",
            "-f",
            "json",
            "ids.ts",
        ],
        1,
    );
    assert!(out.contains("typescript(no-duplicate-enum-values)"));
    assert_eq!(
        fs::read_to_string(p.0.join("ids.ts")).unwrap(),
        "const name = \"me\" as const; enum Id { User = 0xff, Admin = 255 } const ok = x < 3 > 3;"
    );
}
