//! Resolve JSONC configs in inheritance order, then group files by applicable overrides.
//! CLI rule levels are always applied last. A group shares one plugin realm.
use super::{paths, severity, Options, Result, Rule, RULES};
use crate::pm::document::{parse, Format, Value};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

#[derive(Clone, Default)]
pub(super) struct Native {
    pub max_classes: Option<usize>,
    pub skip_expr: bool,
    pub max_lines: Option<usize>,
    pub skip_blank: bool,
    pub skip_comments: bool,
    pub inline_ignore: Option<String>,
    pub warn_terms: Option<Vec<String>>,
    pub decoration: String,
    pub anywhere: bool,
    pub require_unicode: Option<char>,
    pub bom: bool,
    pub allowed_native: Vec<String>,

    pub param_props: bool,
    pub param_names: Vec<String>,
    pub param_patterns: Vec<String>,
    pub label_loop: bool,
    pub label_switch: bool,
    pub skip_self_props: bool,
    pub loop_update: bool,
    pub negated_order: bool,
    pub typeof_string: bool,
    pub empty_params: bool,
    pub implicit_return: bool,
    pub native_props: [Vec<String>; 4],
    pub shorthand: ShorthandOptions,
    pub imports: ImportOptions,
    pub promise: PromiseOptions,
    pub spread_message: String,
    pub rest_message: String,
    pub callbacks: Option<Vec<String>>,
    pub err_name: Option<String>,
    pub exports_short: bool,
    pub batch_assign: bool,
    pub grouping: bool,
    pub allow_call: bool,
    pub ignored_sync: Vec<String>,
    pub root_sync: bool,
    pub allowed_env: Vec<String>,
    pub ignore_bin: bool,
    pub hooks: [Vec<String>; 2],
    pub console_allow: Vec<String>,
    pub unused: UnusedOptions,
    pub globals: std::collections::BTreeMap<String, bool>,
    pub env: std::collections::BTreeMap<String, bool>,
    pub typeof_undef: bool,
    pub smart_eq: bool,
    pub max_params: Option<usize>,
    pub skip_nan_switch: bool,
    pub nan_index: bool,
    pub loop_checks: Option<bool>,
    pub all_assignments: bool,
    pub no_compound: bool,
    pub no_default_assignment: bool,
    pub allow_empty: Vec<String>,
    pub inner_bool: bool,
    pub null_eq: String,
    pub ignore_export: bool,
    pub ignore_import: bool,
    pub ignore_destructuring: bool,
    pub ts: TypeOptions,
}
#[derive(Clone, Default)]
pub(super) struct TypeOptions {
    pub directive: [Directive; 4],
    pub min_desc: Option<usize>,
    pub triple: [Option<String>; 3],
    pub fix_unknown: bool,
    pub ignore_rest: bool,
    pub deny_destructure: bool,
    pub aliases: Vec<String>,
    pub allow_declarations: bool,
    pub allow_definition: Option<bool>,
    pub allow_extends: bool,
    pub allow_bits: bool,
    pub require: [Vec<String>; 2],
    pub import_equals: bool,
}
#[derive(Clone, Default)]
pub(super) enum Directive {
    #[default]
    Default,
    Ban,
    Allow,
    Description(Option<String>),
}
#[derive(Clone, Default)]
pub(super) struct ShorthandOptions {
    pub mode: String,
    pub avoid_quotes: bool,
    pub ignore_constructors: bool,
    pub arrows: bool,
    pub ignore: Option<String>,
}
#[derive(Clone, Default)]
pub(super) struct ImportOptions {
    pub include_exports: bool,
    pub separate_types: bool,
    pub absolute_first: bool,
    pub skip_esm: bool,
    pub skip_cjs: bool,
    pub amd: bool,
    pub dynamic_import: bool,
    pub allow_node: Vec<String>,
    pub unassigned: Vec<String>,
    pub namespace: Vec<String>,
    pub allow_require: bool,
    pub primitive: bool,
    pub forbid_conditional: bool,
    pub query: bool,
    pub inline: bool,
    pub any: bool,
    pub anonymous: Vec<String>,
    pub type_style: String,
    pub max: Option<usize>,
    pub skip_types: bool,
    pub lines: Option<usize>,
    pub exact: bool,
    pub comments: bool,
}
#[derive(Clone, Default)]
pub(super) struct UnusedOptions {
    pub vars: Option<String>,
    pub params: Option<String>,
    pub caught: Option<String>,
    pub local: bool,
    pub args: String,
    pub skip_catch: bool,
}
#[derive(Clone, Default)]
pub(super) struct PromiseOptions {
    pub strict: bool,
    pub allow_reject: bool,
    pub exempt_declarations: bool,
    pub ignore_last: bool,
    pub ignore_assignment: Option<Vec<String>>,
    pub allow_then: bool,
    pub allow_then_strict: bool,
    pub allow_finally: bool,
    pub terminators: Option<Vec<String>>,
    pub allowed_methods: Vec<String>,
    pub resolve: Option<String>,
    pub reject: Option<String>,
    pub timeouts: bool,
    pub exceptions: Vec<String>,
    pub callbacks: Option<Vec<String>>,
}
impl UnusedOptions {
    fn parse(value: &Value) -> Result<Self> {
        let mut opt = Self::default();
        if let Value::String(mode) = value {
            opt.local = match mode.as_str() {
                "local" => true,
                "all" => false,
                _ => return Err("invalid no-unused-vars mode".into()),
            };
            return Ok(opt);
        }
        for (k, v) in value.entries().map_err(|e| e.to_string())? {
            let s = v
                .text()
                .map_err(|_| format!("expected string option {k}"))?;
            match k.as_str() {
                "vars" if matches!(s, "all" | "local") => opt.local = s == "local",
                "args" if matches!(s, "none" | "after-used" | "all") => opt.args = s.to_string(),
                "caughtErrors" if matches!(s, "none" | "all") => opt.skip_catch = s == "none",
                "varsIgnorePattern" | "argsIgnorePattern" | "caughtErrorsIgnorePattern" => {
                    lumen_host::TextPattern::new(s).map_err(|e| format!("{k}: {e}"))?;
                    let target = match k.as_str() {
                        "varsIgnorePattern" => &mut opt.vars,
                        "argsIgnorePattern" => &mut opt.params,
                        _ => &mut opt.caught,
                    };
                    *target = Some(s.to_string())
                }
                _ => return Err(format!("invalid or unsupported no-unused-vars option {k}")),
            }
        }
        Ok(opt)
    }
}
impl Native {
    fn options(&mut self, rule: Rule, args: &[Value]) -> Result<()> {
        let invalid = || format!("invalid or unsupported options for {}", rule.name());
        let keys = |obj: &Value, known: &[&str]| -> Result<()> {
            if obj
                .entries()
                .map_err(|_| invalid())?
                .iter()
                .all(|(k, _)| known.contains(&k.as_str()))
            {
                Ok(())
            } else {
                Err(invalid())
            }
        };
        let flag = |obj: &Value, key: &str| match obj.get(key) {
            None => Ok(false),
            Some(Value::Literal(v)) if v == "true" || v == "false" => Ok(v == "true"),
            _ => Err(invalid()),
        };
        let promise = &mut self.promise;
        let imports = &mut self.imports;
        let number = |v: &Value| match v {
            Value::Literal(s) => s.parse::<usize>().map_err(|_| invalid()),
            _ => Err(invalid()),
        };
        match (rule, args) {
            (Rule::TsComment, [o]) => {
                keys(
                    o,
                    &[
                        "minimumDescriptionLength",
                        "ts-check",
                        "ts-nocheck",
                        "ts-ignore",
                        "ts-expect-error",
                    ],
                )?;
                self.ts.min_desc = o.get("minimumDescriptionLength").map(number).transpose()?;
                for (n, key) in ["ts-check", "ts-nocheck", "ts-ignore", "ts-expect-error"]
                    .iter()
                    .enumerate()
                {
                    self.ts.directive[n] = match o.get(key) {
                        None => Directive::Default,
                        Some(Value::Literal(v)) if v == "true" => Directive::Ban,
                        Some(Value::Literal(v)) if v == "false" => Directive::Allow,
                        Some(Value::String(v)) if v == "allow-with-description" => {
                            Directive::Description(None)
                        }
                        Some(v) => {
                            keys(v, &["descriptionFormat"])?;
                            let pattern = match v.get("descriptionFormat") {
                                None => None,
                                Some(Value::String(pat)) => {
                                    lumen_host::TextPattern::new(pat)?;
                                    Some(pat.clone())
                                }
                                _ => return Err(invalid()),
                            };
                            Directive::Description(pattern)
                        }
                    };
                }
            }
            (Rule::TripleSlash, [o]) => {
                keys(o, &["lib", "path", "types"])?;
                for (n, key) in ["lib", "path", "types"].iter().enumerate() {
                    self.ts.triple[n] = match o.get(key) {
                        None => None,
                        Some(Value::String(mode))
                            if matches!(mode.as_str(), "always" | "never")
                                || n == 2 && mode == "prefer-import" =>
                        {
                            Some(mode.clone())
                        }
                        _ => return Err(invalid()),
                    };
                }
            }
            (Rule::Any, [o]) => {
                keys(o, &["fixToUnknown", "ignoreRestArgs"])?;
                self.ts.fix_unknown = flag(o, "fixToUnknown")?;
                self.ts.ignore_rest = flag(o, "ignoreRestArgs")?;
            }
            (Rule::ThisAlias, [o]) => {
                keys(o, &["allowedNames", "allowNames", "allowDestructuring"])?;
                self.ts.deny_destructure =
                    o.get("allowDestructuring").is_some() && !flag(o, "allowDestructuring")?;
                self.ts.aliases = strings(
                    o,
                    if o.get("allowNames").is_some() {
                        "allowNames"
                    } else {
                        "allowedNames"
                    },
                )?;
            }
            (Rule::NoNamespace, [o]) => {
                keys(o, &["allowDeclarations", "allowDefinitionFiles"])?;
                self.ts.allow_declarations = flag(o, "allowDeclarations")?;
                self.ts.allow_definition = o
                    .get("allowDefinitionFiles")
                    .map(|_| flag(o, "allowDefinitionFiles"))
                    .transpose()?;
            }
            (Rule::EmptyInterface, [o]) => {
                keys(o, &["allowSingleExtends", "allow_single_extends"])?;
                self.ts.allow_extends =
                    flag(o, "allowSingleExtends")? || flag(o, "allow_single_extends")?;
            }
            (Rule::EnumLiteral, [o]) => {
                keys(o, &["allowBitwiseExpressions"])?;
                self.ts.allow_bits = flag(o, "allowBitwiseExpressions")?;
            }
            (Rule::RequireImports | Rule::VarRequires, [o]) => {
                if rule == Rule::RequireImports {
                    keys(o, &["allow", "allowAsImport"])?;
                    self.ts.import_equals = flag(o, "allowAsImport")?;
                } else {
                    keys(o, &["allow"])?
                }
                let patterns = strings(o, "allow")?;
                for pat in &patterns {
                    lumen_host::TextPattern::new(pat)?;
                }
                self.ts.require[usize::from(rule == Rule::VarRequires)] = patterns;
            }
            (Rule::PropJsx | Rule::PropArray | Rule::PropFunc | Rule::PropObject, [o]) => {
                keys(o, &["nativeAllowList"])?;
                self.native_props[rule as usize - Rule::PropJsx as usize] =
                    match o.get("nativeAllowList") {
                        Some(Value::String(s)) if s == "all" => vec!["*".into()],
                        _ => strings(o, "nativeAllowList")?,
                    }
            }

            (Rule::MaxClasses, [v @ Value::Literal(_)]) => {
                self.max_classes = Some(number(v)?);
                self.skip_expr = false
            }
            (Rule::MaxClasses, [o]) => {
                keys(o, &["max", "ignoreExpressions"])?;
                self.max_classes = o.get("max").map(number).transpose()?;
                self.skip_expr = flag(o, "ignoreExpressions")?
            }
            (Rule::MaxLines, [v @ Value::Literal(_)]) => {
                self.max_lines = Some(number(v)?);
                self.skip_blank = false;
                self.skip_comments = false
            }
            (Rule::MaxLines, [o]) => {
                keys(o, &["max", "skipComments", "skipBlankLines"])?;
                self.max_lines = o.get("max").map(number).transpose()?;
                self.skip_blank = flag(o, "skipBlankLines")?;
                self.skip_comments = flag(o, "skipComments")?
            }
            (Rule::InlineComment, [o]) => {
                keys(o, &["ignorePattern"])?;
                self.inline_ignore = o
                    .get("ignorePattern")
                    .map(|v| v.text().map(str::to_string).map_err(|_| invalid()))
                    .transpose()?;
                if let Some(pat) = &self.inline_ignore {
                    lumen_host::TextPattern::new(pat)?;
                }
            }
            (Rule::WarningComment, [o]) => {
                keys(o, &["terms", "location", "decoration"])?;
                self.warn_terms = if o.get("terms").is_some() {
                    Some(
                        strings(o, "terms")?
                            .into_iter()
                            .map(|t| t.to_lowercase())
                            .collect(),
                    )
                } else {
                    None
                };
                self.decoration = strings(o, "decoration")?.concat();
                self.anywhere = match o.get("location") {
                    None => false,
                    Some(Value::String(s)) if s == "anywhere" || s == "start" => s == "anywhere",
                    _ => return Err(invalid()),
                }
            }
            (Rule::ExtendNative, [o]) => {
                keys(o, &["exceptions"])?;
                self.allowed_native = strings(o, "exceptions")?
            }
            (Rule::Bom, [Value::String(s)]) if matches!(s.as_str(), "always" | "never") => {
                self.bom = s == "always"
            }
            (Rule::UnicodeRegex, [o]) => {
                keys(o, &["requireFlag"])?;
                self.require_unicode = match o.get("requireFlag") {
                    None => None,
                    Some(Value::String(s)) if matches!(s.as_str(), "u" | "v") => s.chars().next(),
                    _ => return Err(invalid()),
                }
            }

            (Rule::Increment, [o]) => {
                keys(o, &["allowForLoopAfterthoughts"])?;
                self.loop_update = flag(o, "allowForLoopAfterthoughts")?;
            }
            (Rule::UnsafeNegation, [o]) => {
                keys(o, &["enforceForOrderingRelations"])?;
                self.negated_order = flag(o, "enforceForOrderingRelations")?;
            }
            (Rule::Typeof, [o]) => {
                keys(o, &["requireStringLiterals"])?;
                self.typeof_string = flag(o, "requireStringLiterals")?;
            }
            (Rule::EmptyPattern, [o]) => {
                keys(o, &["allowObjectPatternsAsParameters"])?;
                self.empty_params = flag(o, "allowObjectPatternsAsParameters")?;
            }
            (Rule::GetterReturn, [o]) => {
                keys(o, &["allowImplicit"])?;
                self.implicit_return = flag(o, "allowImplicit")?;
            }
            (Rule::SelfAssign, [o]) => {
                keys(o, &["props"])?;
                self.skip_self_props = o.get("props").is_some() && !flag(o, "props")?;
            }
            (Rule::NoLabels, [o]) => {
                keys(o, &["allowLoop", "allowSwitch"])?;
                self.label_loop = flag(o, "allowLoop")?;
                self.label_switch = flag(o, "allowSwitch")?;
            }
            (Rule::ParameterAssign, [o]) => {
                keys(
                    o,
                    &[
                        "props",
                        "ignorePropertyModificationsFor",
                        "ignorePropertyModificationsForRegex",
                    ],
                )?;
                self.param_props = flag(o, "props")?;
                self.param_names = strings(o, "ignorePropertyModificationsFor")?;
                self.param_patterns = strings(o, "ignorePropertyModificationsForRegex")?;
                for pat in &self.param_patterns {
                    lumen_host::TextPattern::new(pat)?;
                }
            }

            (Rule::Shorthand, [Value::String(mode), rest @ ..])
                if rest.len() <= 1
                    && matches!(
                        mode.as_str(),
                        "always"
                            | "never"
                            | "methods"
                            | "properties"
                            | "consistent"
                            | "consistent-as-needed"
                    ) =>
            {
                let mut sh = ShorthandOptions {
                    mode: mode.clone(),
                    ..ShorthandOptions::default()
                };
                if let Some(o) = rest.first() {
                    keys(
                        o,
                        &[
                            "avoidQuotes",
                            "ignoreConstructors",
                            "avoidExplicitReturnArrows",
                            "methodsIgnorePattern",
                        ],
                    )?;
                    sh.avoid_quotes = flag(o, "avoidQuotes")?;
                    sh.ignore_constructors = flag(o, "ignoreConstructors")?;
                    sh.arrows = flag(o, "avoidExplicitReturnArrows")?;
                    if let Some(v) = o.get("methodsIgnorePattern") {
                        let pattern = v.text().map_err(|_| invalid())?;
                        lumen_host::TextPattern::new(pattern)?;
                        sh.ignore = Some(pattern.into())
                    }
                }
                self.shorthand = sh;
            }
            (Rule::NoDuplicateImports, [o]) => {
                keys(o, &["includeExports", "allowSeparateTypeImports"])?;
                imports.include_exports = flag(o, "includeExports")?;
                imports.separate_types = flag(o, "allowSeparateTypeImports")?;
            }
            (Rule::ImportFirst, [Value::String(s)])
                if matches!(s.as_str(), "absolute-first" | "disable-absolute-first") =>
            {
                imports.absolute_first = s == "absolute-first"
            }
            (Rule::ImportTypes, [Value::String(s)])
                if matches!(
                    s.as_str(),
                    "prefer-top-level" | "prefer-inline" | "prefer-top-level-if-only-type-imports"
                ) =>
            {
                imports.type_style = s.clone()
            }
            (Rule::MaxDeps, [v @ Value::Literal(_)]) => {
                imports.max = Some(number(v)?);
                imports.skip_types = false
            }
            (Rule::MaxDeps, [o]) => {
                keys(o, &["max", "ignoreTypeImports"])?;
                imports.max = o.get("max").map(number).transpose()?;
                imports.skip_types = flag(o, "ignoreTypeImports")?;
            }
            (Rule::NewlineImport, [o]) => {
                keys(o, &["count", "exactCount", "considerComments"])?;
                imports.lines = o.get("count").map(number).transpose()?;
                if imports.lines.is_some_and(|n| n > 10000) {
                    return Err(invalid());
                }
                imports.exact = flag(o, "exactCount")?;
                imports.comments = flag(o, "considerComments")?;
            }
            (Rule::PreferDefault, [o]) => {
                keys(o, &["target"])?;
                imports.any = match o.get("target") {
                    None => false,
                    Some(Value::String(s)) if s == "any" || s == "single" => s == "any",
                    _ => return Err(invalid()),
                }
            }
            (Rule::DuplicateModules, [o]) => {
                keys(o, &["considerQueryString", "prefer-inline", "preferInline"])?;
                imports.query = flag(o, "considerQueryString")?;
                imports.inline = flag(o, "prefer-inline")? || flag(o, "preferInline")?;
            }
            (Rule::AbsolutePath, [o]) => {
                keys(o, &["esmodule", "commonjs", "amd"])?;
                imports.skip_esm = o.get("esmodule").is_some() && !flag(o, "esmodule")?;
                imports.skip_cjs = o.get("commonjs").is_some() && !flag(o, "commonjs")?;
                imports.amd = flag(o, "amd")?;
            }
            (Rule::DynamicRequire, [o]) => {
                keys(o, &["esmodule"])?;
                imports.dynamic_import = flag(o, "esmodule")?
            }
            (Rule::NodeModules, [o]) => {
                keys(o, &["allow"])?;
                imports.allow_node = strings(o, "allow")?
            }
            (Rule::UnassignedImport, [o]) => {
                keys(o, &["allow"])?;
                imports.unassigned = strings(o, "allow")?
            }
            (Rule::WildcardImport, [o]) => {
                keys(o, &["ignore"])?;
                imports.namespace = strings(o, "ignore")?
            }
            (Rule::CommonJs, [o]) => {
                keys(
                    o,
                    &[
                        "allowRequire",
                        "allowConditionalRequire",
                        "allowPrimitiveModules",
                    ],
                )?;
                imports.allow_require = flag(o, "allowRequire")?;
                imports.primitive = flag(o, "allowPrimitiveModules")?;
                imports.forbid_conditional = o.get("allowConditionalRequire").is_some()
                    && !flag(o, "allowConditionalRequire")?;
            }
            (Rule::AnonymousDefault, [o]) => {
                let allowed = [
                    "allowLiteral",
                    "allowObject",
                    "allowNew",
                    "allowArray",
                    "allowArrowFunction",
                    "allowAnonymousClass",
                    "allowAnonymousFunction",
                    "allowCallExpression",
                ];
                keys(o, &allowed)?;
                imports.anonymous.clear();
                for k in allowed {
                    if k == "allowCallExpression" {
                        if o.get(k).is_some() && !flag(o, k)? {
                            imports.anonymous.push(k.into())
                        }
                    } else if flag(o, k)? {
                        imports.anonymous.push(k.into())
                    }
                }
            }
            (Rule::JHooks | Rule::VHooks, [o]) => {
                keys(o, &["allow"])?;
                self.hooks[usize::from(rule == Rule::VHooks)] = strings(o, "allow")?;
            }
            (Rule::NoChaining, [o]) => {
                keys(o, &["message"])?;
                // Custom help text is not part of the diagnostic message.
                if let Some(v) = o.get("message") {
                    v.text().map_err(|_| invalid())?;
                }
            }
            (Rule::RestProperties, [o]) => {
                keys(o, &["objectRestMessage", "objectSpreadMessage"])?;
                let text = |k| {
                    o.get(k)
                        .map(|v| v.text().map(str::to_owned).map_err(|_| invalid()))
                        .transpose()
                        .map(Option::unwrap_or_default)
                };
                self.spread_message = text("objectSpreadMessage")?;
                self.rest_message = text("objectRestMessage")?
            }
            (Rule::AwaitThen, [o]) => {
                keys(o, &["strict"])?;
                promise.strict = flag(o, "strict")?
            }
            (Rule::SpecOnly, [o]) => {
                keys(o, &["allowedMethods"])?;
                promise.allowed_methods = strings(o, "allowedMethods")?
            }
            (Rule::ReturnWrap, [o]) => {
                keys(o, &["allowReject"])?;
                promise.allow_reject = flag(o, "allowReject")?
            }
            (Rule::PromiseInCallback, [o]) => {
                keys(o, &["exemptDeclarations"])?;
                promise.exempt_declarations = flag(o, "exemptDeclarations")?
            }
            (Rule::AlwaysReturn, [o]) => {
                keys(o, &["ignoreLastCallback", "ignoreAssignmentVariable"])?;
                promise.ignore_last = flag(o, "ignoreLastCallback")?;
                promise.ignore_assignment = o
                    .get("ignoreAssignmentVariable")
                    .map(|_| strings(o, "ignoreAssignmentVariable"))
                    .transpose()?
            }
            (Rule::ParamNames, [o]) => {
                keys(o, &["resolvePattern", "rejectPattern"])?;
                for (key, slot) in [
                    ("resolvePattern", &mut promise.resolve),
                    ("rejectPattern", &mut promise.reject),
                ] {
                    *slot = match o.get(key) {
                        Some(Value::String(s)) => {
                            lumen_host::TextPattern::new(s)?;
                            Some(s.clone())
                        }
                        None => None,
                        _ => return Err(invalid()),
                    }
                }
            }
            (Rule::CatchOrReturn, [o]) => {
                keys(
                    o,
                    &[
                        "allowThen",
                        "allowThenStrict",
                        "allowFinally",
                        "terminationMethod",
                    ],
                )?;
                promise.allow_then = flag(o, "allowThen")?;
                promise.allow_then_strict = flag(o, "allowThenStrict")?;
                promise.allow_finally = flag(o, "allowFinally")?;
                promise.terminators = match o.get("terminationMethod") {
                    None => None,
                    Some(Value::String(s)) => Some(vec![s.clone()]),
                    _ => Some(strings(o, "terminationMethod")?),
                }
            }
            (Rule::NoCallbackInPromise, [o]) => {
                keys(o, &["timeoutsErr", "exceptions", "callbacks"])?;
                promise.timeouts = flag(o, "timeoutsErr")?;
                promise.exceptions = strings(o, "exceptions")?;
                promise.callbacks = o
                    .get("callbacks")
                    .map(|_| strings(o, "callbacks"))
                    .transpose()?
            }
            (Rule::CallbackReturn, [Value::Array(items)]) => {
                self.callbacks = Some(
                    items
                        .iter()
                        .map(|v| v.text().map(str::to_owned).map_err(|_| invalid()))
                        .collect::<Result<_>>()?,
                )
            }
            (Rule::HandleErr, [Value::String(name)]) => {
                if name.starts_with('^') {
                    lumen_host::TextPattern::new(name)?;
                }
                self.err_name = Some(name.clone())
            }
            (Rule::ExportsStyle, [Value::String(mode), rest @ ..])
                if matches!(mode.as_str(), "exports" | "module.exports") && rest.len() <= 1 =>
            {
                self.exports_short = mode == "exports";
                self.batch_assign = if let [o] = rest {
                    keys(o, &["allowBatchAssign"])?;
                    flag(o, "allowBatchAssign")?
                } else {
                    false
                }
            }
            (Rule::MixedRequires, [Value::Literal(v)])
                if matches!(v.as_str(), "true" | "false") =>
            {
                self.grouping = v == "true";
                self.allow_call = false
            }
            (Rule::MixedRequires, [o]) => {
                keys(o, &["grouping", "allowCall"])?;
                self.grouping = flag(o, "grouping")?;
                self.allow_call = flag(o, "allowCall")?
            }
            (Rule::SyncMethod, [o]) => {
                keys(o, &["allowAtRootLevel", "ignores"])?;
                self.root_sync = flag(o, "allowAtRootLevel")?;
                self.ignored_sync = strings(o, "ignores")?
            }
            (Rule::ProcessEnv, [o]) => {
                keys(o, &["allowedVariables"])?;
                self.allowed_env = strings(o, "allowedVariables")?
            }
            (Rule::TopAwait, [o]) => {
                keys(o, &["ignoreBin"])?;
                self.ignore_bin = flag(o, "ignoreBin")?
            }
            (Rule::MaxParams, [value]) => {
                let v = if let Value::Object(_) = value {
                    keys(value, &["max", "maximum"])?;
                    value
                        .get("max")
                        .or_else(|| value.get("maximum"))
                        .ok_or_else(invalid)?
                } else {
                    value
                };
                if let Value::Literal(n) = v {
                    self.max_params = Some(n.parse().map_err(|_| invalid())?)
                } else {
                    return Err(invalid());
                }
            }
            (Rule::Unused, [value]) => self.unused = UnusedOptions::parse(value)?,
            (Rule::Undef, [value]) => {
                keys(value, &["typeof"])?;
                self.typeof_undef = value["typeof"] == Value::Literal("true".into())
            }
            (Rule::ExtraBool, [o]) => {
                keys(
                    o,
                    &["enforceForInnerExpressions", "enforceForLogicalOperands"],
                )?;
                self.inner_bool =
                    flag(o, "enforceForInnerExpressions")? || flag(o, "enforceForLogicalOperands")?;
            }
            (Rule::Nan, [o]) => {
                keys(o, &["enforceForSwitchCase", "enforceForIndexOf"])?;
                self.skip_nan_switch =
                    o.get("enforceForSwitchCase").is_some() && !flag(o, "enforceForSwitchCase")?;
                self.nan_index = flag(o, "enforceForIndexOf")?;
            }
            (Rule::NoEmptyFn, [o]) => {
                keys(o, &["allow"])?;
                self.allow_empty = strings(o, "allow")?
                    .into_iter()
                    .map(|name| {
                        let mut key = name.to_lowercase().replace('-', "");
                        if !key.ends_with('s') {
                            key.push('s')
                        }
                        key
                    })
                    .collect()
            }
            (Rule::AssignmentOp, [Value::String(mode)])
                if matches!(mode.as_str(), "always" | "never") =>
            {
                self.no_compound = mode == "never"
            }
            (Rule::CondAssign, [Value::String(mode)])
                if matches!(mode.as_str(), "always" | "except-parens") =>
            {
                self.all_assignments = mode == "always"
            }
            (Rule::Condition, [o]) => {
                keys(o, &["checkLoops"])?;
                self.loop_checks = match o.get("checkLoops") {
                    None => None,
                    Some(Value::String(s)) if s == "allExceptWhileTrue" => None,
                    Some(Value::String(s)) if s == "all" || s == "none" => Some(s == "all"),
                    _ => Some(flag(o, "checkLoops")?),
                }
            }
            (Rule::NoBoolTernary, [o]) => {
                keys(o, &["defaultAssignment"])?;
                self.no_default_assignment =
                    o.get("defaultAssignment").is_some() && !flag(o, "defaultAssignment")?;
            }
            // Oxlint accepts both names for compatibility and always requires the radix.
            (Rule::Radix, [Value::String(mode)])
                if matches!(mode.as_str(), "always" | "as-needed") => {}
            (Rule::Console, [options]) => {
                keys(options, &["allow"])?;
                self.console_allow = strings(options, "allow")?;
            }
            (Rule::Eq, [Value::String(mode), rest @ ..])
                if matches!(mode.as_str(), "always" | "smart") && rest.len() <= 1 =>
            {
                self.smart_eq = mode == "smart";
                self.null_eq = if let Some(obj) = rest.first() {
                    keys(obj, &["null"])?;
                    match obj["null"].text().map_err(|_| invalid())? {
                        v @ ("always" | "never" | "ignore") => v.to_owned(),
                        _ => return Err(invalid()),
                    }
                } else {
                    String::new()
                };
            }
            (Rule::RedundantRename, [options]) => {
                keys(
                    options,
                    &["ignoreDestructuring", "ignoreImport", "ignoreExport"],
                )?;
                let flag = |name: &str| match options.get(name) {
                    None => Ok(false),
                    Some(Value::Literal(v)) if v == "true" || v == "false" => Ok(v == "true"),
                    _ => Err(invalid()),
                };
                self.ignore_destructuring = flag("ignoreDestructuring")?;
                self.ignore_import = flag("ignoreImport")?;
                self.ignore_export = flag("ignoreExport")?;
            }
            _ => return Err(invalid()),
        }
        Ok(())
    }
}

pub(super) struct Override {
    root: PathBuf,
    path: PathBuf,
    files: Vec<String>,
    exclude: Vec<String>,
    item: Value,
}
fn strings(config: &Value, key: &str) -> Result<Vec<String>> {
    match config.get(key) {
        None => Ok(vec![]),
        Some(Value::Array(items)) => items
            .iter()
            .map(|v| {
                v.text()
                    .map(str::to_owned)
                    .map_err(|_| format!("{key} must contain strings"))
            })
            .collect(),
        _ => Err(format!("{key} must be an array")),
    }
}

pub(super) fn groups(
    files: Vec<PathBuf>,
    layers: &[Override],
    base: &Options,
    rules: &[(String, u8)],
) -> Result<Vec<(Options, Vec<PathBuf>)>> {
    let mut groups = BTreeMap::<Vec<usize>, Vec<PathBuf>>::new();
    if layers.is_empty() {
        groups.insert(Vec::new(), files);
    } else {
        let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
        for path in files {
            let rel = path
                .strip_prefix(&cwd)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            let mut keys = vec![];
            for (i, layer) in layers.iter().enumerate() {
                let file = if layer.root.as_os_str().is_empty() {
                    rel.as_str()
                } else {
                    rel.strip_prefix(&layer.root.to_string_lossy().replace('\\', "/"))
                        .unwrap_or(&rel)
                        .trim_start_matches('/')
                };
                let matches = |p: &String| paths::matches(p.trim_start_matches("./"), file);
                if layer.files.iter().any(matches) && !layer.exclude.iter().any(matches) {
                    keys.push(i)
                }
            }
            groups.entry(keys).or_default().push(path);
        }
    }
    groups
        .into_iter()
        .map(|(keys, files)| {
            let mut opt = base.clone();
            for index in keys {
                let layer = &layers[index];
                opt.apply(&layer.path, &layer.item)?;
            }
            opt.cli(rules)?;
            Ok((opt, files))
        })
        .collect()
}
impl Options {
    fn set(&mut self, key: &str, v: u8) -> Result<()> {
        let key = key.trim().trim_matches(['"', '\'']);
        match key {
            "all" | "*" | "correctness" | "style" | "perf" | "suspicious" | "restriction"
            | "nursery" | "pedantic" => {
                for (id, name, ..) in RULES {
                    let category = id.category();
                    let selected =
                        key == "*" || key == "all" && category != "nursery" || category == key;
                    let enabled = name.split_once('/').is_none_or(|(p, _)| {
                        matches!(p, "unicorn" | "typescript" | "oxc")
                            || self.extra_plugins.iter().any(|k| k == p)
                    });
                    if selected && (v == 0 || enabled) {
                        self.levels[*id as usize] = Some(v)
                    }
                }
            }
            _ if key.ends_with("/*") => {
                let mut found = false;
                for (id, name, ..) in RULES {
                    if name.starts_with(&key[..key.len() - 1]) {
                        self.levels[*id as usize] = Some(v);
                        found = true
                    }
                }
                if !found {
                    return Err(format!("unknown plugin '{key}'"));
                }
            }
            _ => {
                let r = Rule::parse(key).ok_or_else(|| format!("unsupported rule '{key}'"))?;
                self.levels[r as usize] = Some(v);
            }
        }
        Ok(())
    }
    pub(super) fn configure(
        &mut self,
        path: &Path,
        layers: &mut Vec<Override>,
        stack: &mut Vec<PathBuf>,
    ) -> Result<()> {
        let path = path
            .canonicalize()
            .map_err(|e| format!("{}: {e}", path.display()))?;
        if stack.contains(&path) || stack.len() >= 64 {
            return Err(format!(
                "cyclic or too deeply nested config: {}",
                path.display()
            ));
        }
        stack.push(path.clone());
        let src = fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let config = parse(&src, Format::Bun).map_err(|e| format!("{}: {e}", path.display()))?;
        config.entries().map_err(|e| e.to_string())?;
        for base in strings(&config, "extends")? {
            self.configure(&path.with_file_name(base), layers, stack)?;
        }
        self.apply(&path, &config)?;
        self.ignore.extend(strings(&config, "ignorePatterns")?);
        if let Some(overrides) = config.get("overrides") {
            let Value::Array(list) = overrides else {
                return Err("overrides must be an array".into());
            };
            for item in list {
                let files = strings(item, "files")?;
                if files.is_empty() {
                    return Err("overrides require files".into());
                }
                let exclude = strings(item, "excludeFiles")?;
                layers.push(Override {
                    root: PathBuf::new(),
                    path: path.clone(),
                    files,
                    exclude,
                    item: item.clone(),
                });
            }
        }
        stack.pop();
        Ok(())
    }
    fn apply(&mut self, path: &Path, config: &Value) -> Result<()> {
        self.plugin.load(path, config)?;
        for (k, v) in config.section("globals").map_err(|e| e.to_string())? {
            match v {
                Value::String(s)
                    if matches!(
                        s.as_str(),
                        "off" | "readonly" | "readable" | "writable" | "writeable"
                    ) =>
                {
                    self.native.globals.insert(k.clone(), s != "off");
                }
                Value::Literal(s) if s == "true" || s == "false" => {
                    self.native.globals.insert(k.clone(), true);
                }
                _ => return Err(format!("invalid global setting for {k}")),
            }
        }
        for (k, v) in config.section("env").map_err(|e| e.to_string())? {
            match v {
                Value::Literal(s) if s == "true" || s == "false" => {
                    self.native.env.insert(k.clone(), s == "true");
                }
                _ => return Err(format!("invalid environment setting for {k}")),
            }
        }
        let mut names = strings(config, "plugins")?;
        for name in &mut names {
            if name == "react-perf" {
                *name = "react_perf".into()
            }
        }
        if config.get("plugins").is_some() {
            self.extra_plugins.extend(names.iter().cloned());
            for (id, name, _, _) in RULES {
                if let Some((plugin, _)) = name.split_once('/') {
                    if !names.iter().any(|n| n == plugin) {
                        self.levels[*id as usize] = Some(0)
                    }
                }
            }
        }
        if let Some(categories) = config.get("categories") {
            for (category, level) in categories.entries().map_err(|e| e.to_string())? {
                let value = match level {
                    Value::String(s) | Value::Literal(s) => severity(s)?,
                    _ => return Err(format!("invalid severity for {category}")),
                };
                if !matches!(
                    category.as_str(),
                    "all"
                        | "correctness"
                        | "style"
                        | "suspicious"
                        | "restriction"
                        | "nursery"
                        | "pedantic"
                        | "perf"
                ) {
                    return Err(format!("unsupported rule category {category}"));
                }
                self.set(category, value)?;
            }
        }
        for (key, v) in config.section("rules").map_err(|e| e.to_string())? {
            let (level, args) = match v {
                Value::Array(values) => {
                    (values.first().ok_or("missing rule severity")?, &values[1..])
                }
                other => (other, &[][..]),
            };
            let v = match level {
                Value::String(s) | Value::Literal(s) => severity(s)?,
                _ => return Err(format!("invalid severity for {key}")),
            };
            if Rule::parse(key).is_none() && key.contains('/') && !self.plugin.modules.is_empty() {
                self.plugin.rule(key, v, args);
                continue;
            }
            if !args.is_empty() {
                self.native.options(
                    Rule::parse(key).ok_or_else(|| format!("unsupported rule {key}"))?,
                    args,
                )?;
            }
            self.set(key, v)?;
        }
        Ok(())
    }
    pub(super) fn cli(&mut self, rules: &[(String, u8)]) -> Result<()> {
        for (rule, key, _, _) in RULES {
            if rule.category() == "correctness"
                && key
                    .split_once('/')
                    .is_some_and(|(p, _)| self.extra_plugins.iter().any(|name| name == p))
            {
                self.levels[*rule as usize].get_or_insert(1);
            }
        }
        for (name, v) in rules {
            if !self.plugin.set_level(name, *v) || name == "all" || name == "*" {
                self.set(name, *v)?
            }
        }
        Ok(())
    }
}

/// A nested project starts with CLI defaults and reads its nearest config.
/// Only an explicit extends entry imports levels from the parent project.
pub(super) fn projects(
    files: Vec<PathBuf>,
    base: &Options,
    layers: &[Override],
    nested: Option<&Options>,
    rules: &[(String, u8)],
) -> Result<Vec<(Options, Vec<PathBuf>)>> {
    let Some(initial) = nested else {
        return groups(files, layers, base, rules);
    };
    let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
    let mut roots = BTreeMap::<Option<PathBuf>, Vec<PathBuf>>::new();
    let mut seen = BTreeMap::<PathBuf, Option<PathBuf>>::new();
    for file in files {
        let absolute = cwd.join(&file);
        let mut found = None;
        let mut pending = Vec::new();
        if let Ok(rel) = absolute.strip_prefix(&cwd) {
            if !rel
                .components()
                .any(|c| c == std::path::Component::ParentDir)
            {
                for dir in rel
                    .ancestors()
                    .skip(1)
                    .take_while(|d| !d.as_os_str().is_empty())
                {
                    if let Some(cached) = seen.get(dir) {
                        found = cached.clone();
                        break;
                    }
                    pending.push(dir);
                    if dir.join(".oxlintrc.json").is_file() {
                        found = Some(dir.to_owned());
                        break;
                    }
                }
            }
        }
        for dir in pending {
            seen.insert(dir.to_owned(), found.clone());
        }
        roots.entry(found).or_default().push(file)
    }
    let mut result = Vec::new();
    for (root, mut batch) in roots {
        if let Some(dir) = root {
            let mut opts = initial.clone();
            opts.ignore.clear();
            let mut local = Vec::new();
            opts.configure(&dir.join(".oxlintrc.json"), &mut local, &mut Vec::new())?;
            let relative = |path: &Path| {
                let p = path.strip_prefix(&cwd).unwrap_or(path);
                p.strip_prefix(&dir)
                    .unwrap_or(p)
                    .to_string_lossy()
                    .replace('\\', "/")
            };
            if !opts.no_ignore && !opts.ignore.is_empty() {
                batch.retain(|file| {
                    let rel = relative(file);
                    !opts.ignore.iter().fold(false, |ignored, pattern| {
                        let negative = pattern.starts_with('!');
                        let pat = pattern.trim_start_matches('!').trim_matches('/');
                        if paths::matches(pat, &rel)
                            || rel
                                .match_indices('/')
                                .any(|(i, _)| paths::matches(pat, &rel[..i]))
                        {
                            !negative
                        } else {
                            ignored
                        }
                    })
                });
            }
            for layer in &mut local {
                layer.root = dir.clone();
            }
            if !batch.is_empty() {
                result.extend(groups(batch, &local, &opts, rules)?)
            }
        } else {
            result.extend(groups(batch, layers, base, rules)?)
        }
    }
    Ok(result)
}
