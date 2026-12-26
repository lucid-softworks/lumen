//! Each check has a canonical rule ID, default severity and diagnostic.
use super::{
    scan::{File, Kind},
    Finding, Options,
};
use std::{
    borrow::Cow,
    collections::{HashMap, HashSet},
    ops::Range,
};
macro_rules! rules {
    ($($id:ident $name:literal $ox:literal $message:literal;)*) => {
        #[derive(Copy,Clone,PartialEq,Eq,Debug)]
        pub(super) enum Rule {$($id,)*}
        pub(super) const RULES:&[(Rule,&str,u8,&str)] = &[$((Rule::$id,$name,$ox,$message),)*];
    };
}
rules! {
    DecimalEscape "no-nonoctal-decimal-escape" 1 "Non-octal decimal escape.";
    MisleadingClass "no-misleading-character-class" 1 "Unexpected character in character class.";
    BackReference "no-useless-backreference" 1 "Backreference will be ignored.";
    UnusedLabel "no-unused-labels" 1 "Unused label.";
    ConstComparisons "oxc/const-comparisons" 1 "Unexpected constant comparison";
    Recursive "oxc/only-used-in-recursion" 1 "Parameter is only used in recursive calls.";
    Uninvoked "oxc/uninvoked-array-callback" 1 "Uninvoked array callback";
    MisusedNew "typescript/no-misused-new" 1 "Interfaces cannot be constructed, only classes.";
    ParameterProperty "typescript/no-unnecessary-parameter-property-assignment" 1 "Assignment of parameter property is unnecessary";
    Merging "typescript/no-unsafe-declaration-merging" 1 "Unsafe declaration merging between classes and interfaces.";
    EmptyExport "typescript/no-useless-empty-export" 1 "Empty exports do nothing in module files";
    Namespace "typescript/prefer-namespace-keyword" 1 "Use `namespace` instead of `module` to declare custom TypeScript modules.";
    TripleSlash "typescript/triple-slash-reference" 1 "Use an import instead of a triple slash reference.";
    AwaitPromise "unicorn/no-await-in-promise-methods" 1 "Promise should not be awaited.";
    UselessLength "unicorn/no-useless-length-check" 1 "Found a useless array length check";
    StartsEnds "unicorn/prefer-string-starts-ends-with" 1 "Use startsWith or endsWith.";
    Debugger "no-debugger" 1 "`debugger` statement is not allowed";
    Console "no-console" 0 "Unexpected console statement.";
    Alert "no-alert" 0 "Unexpected alert.";
    Eval "no-eval" 1 "eval can be harmful.";
    Empty "no-empty" 0 "Empty block statement.";
    Any "typescript/no-explicit-any" 0 "Unexpected `any`. Specify a different type.";
    Unused "no-unused-vars" 1 "Unused binding.";
    PreferConst "prefer-const" 0 "Use 'const' instead.";
    Var "no-var" 0 "Unexpected var, use let or const instead.";
    ConstAssign "no-const-assign" 1 "Assignment to constant variable.";
    FnAssign "no-func-assign" 1 "Do not reassign functions.";
    ClassAssign "no-class-assign" 1 "Do not reassign classes.";
    ImportAssign "no-import-assign" 1 "Do not assign to imported bindings";
    Shadow "no-shadow-restricted-names" 1 "Shadowing of a restricted name.";
    SelfAssign "no-self-assign" 1 "this expression is assigned to itself";
    SelfCompare "no-self-compare" 0 "Comparing to itself is potentially pointless.";
    Eq "eqeqeq" 0 "Expected strict equality.";
    Nan "use-isnan" 1 "Checking equality with NaN will always return false";
    NegZero "no-compare-neg-zero" 1 "Do not compare against -0.";
    Typeof "valid-typeof" 1 "Invalid `typeof` comparison value.";
    Condition "no-constant-condition" 1 "Unexpected constant condition";
    CondAssign "no-cond-assign" 1 "Expected a conditional expression and instead saw an assignment";
    Direction "for-direction" 1 "The update clause in this loop moves the variable in the wrong direction";
    DupeKeys "no-dupe-keys" 1 "Duplicate key.";
    DupeCase "no-duplicate-case" 1 "Duplicate case label.";
    DupeElse "no-dupe-else-if" 1 "Duplicate conditions in if-else-if chain";
    Sparse "no-sparse-arrays" 1 "Unexpected comma in middle of array";
    Unreachable "no-unreachable" 1 "Unreachable code.";
    AsyncExecutor "no-async-promise-executor" 1 "Promise executor functions should not be `async`.";
    NewObject "no-object-constructor" 0 "Disallow calls to the `Object` constructor without an argument";
    Undef "no-undef" 0 "Undefined identifier.";
    ArrayConstructor "no-array-constructor" 0 "The array literal notation [] is preferable.";
    Wrapper "no-new-wrappers" 0 "Do not use primitive wrapper constructors.";
    FunctionConstructor "no-new-func" 0 "The Function constructor is eval.";
    NewSymbol "no-new-native-nonconstructor" 1 "This built-in is not a constructor.";
    ObjCalls "no-obj-calls" 1 "This built-in is not callable.";
    Caller "no-caller" 1 "Avoid using arguments.caller or arguments.callee.";
    Iterator "no-iterator" 1 "Reserved name `__iterator__`";
    Proto "no-proto" 0 "The '__proto__' property is deprecated.";
    DeleteVar "no-delete-var" 1 "Variables should not be deleted";
    UnsafeNegation "no-unsafe-negation" 1 "Unexpected negating the left operand of a relational operator.";
    With "no-with" 1 "Unexpected use of `with` statement.";
    EmptyPattern "no-empty-pattern" 1 "Empty object binding pattern";
    EmptyStatic "no-empty-static-block" 1 "Unexpected empty static blocks";
    EmptyClass "no-empty-character-class" 1 "Empty character class will not match anything";
    ControlRegex "no-control-regex" 1 "Unexpected control character in regular expression.";
    UnneededEscape "no-useless-escape" 1 "Unnecessary escape character.";
    RegExp "no-invalid-regexp" 1 "Invalid regular expression flags.";
    RequireYield "require-yield" 1 "This generator function does not have `yield`";
    ThrowLiteral "no-throw-literal" 0 "Expected an error object to be thrown.";
    UselessCatch "no-useless-catch" 1 "Unnecessary try/catch wrapper";
    ExtraBool "no-extra-boolean-cast" 1 "Redundant double negation";
    RedundantRename "no-useless-rename" 1 "Do not rename import, export, or destructured assignments to the same name";
    EmptyFile "unicorn/no-empty-file" 1 "Empty files are not allowed.";
    CtorSuper "constructor-super" 1 "Expected to call `super()`.";
    SuperOrder "no-this-before-super" 1 "Expected to always call `super()` before `this`/`super` property access.";
    ClassDuplicate "no-dupe-class-members" 1 "Duplicate class member.";
    UnusedField "no-unused-private-class-members" 1 "Unused private member.";
    CatchAssign "no-ex-assign" 1 "Do not assign to the exception parameter.";
    GlobalAssign "no-global-assign" 1 "Read-only global.";
    ConstantBinary "no-constant-binary-expression" 1 "Unexpected comparison to newly constructed object";
    Precision "no-loss-of-precision" 1 "This number literal will lose precision at runtime.";
    Setter "no-setter-return" 1 "Setter cannot return a value";
    Unassigned "no-unassigned-vars" 1 "Unassigned variable.";
    Finally "no-unsafe-finally" 1 "Unsafe `finally` block.";
    Optional "no-unsafe-optional-chaining" 1 "Unsafe usage of optional chaining";
    UnusedExpression "no-unused-expressions" 1 "Expected expression to be used";
    Irregular "no-irregular-whitespace" 1 "Unexpected irregular whitespace";
    ArrayArguments "oxc/bad-array-method-on-arguments" 1 "Bad array method on `arguments`.";
    ObjectComparison "oxc/bad-object-literal-comparison" 1 "Unexpected object literal comparison.";
    CharAt "oxc/bad-char-at-comparison" 1 "Invalid character comparison";
    Sequence "oxc/bad-comparison-sequence" 1 "Bad comparison sequence";
    ReplaceAll "oxc/bad-replace-all-arg" 1 "Missing global flag.";
    MatchAll "oxc/bad-match-all-arg" 1 "Missing global flag.";
    MinMax "oxc/bad-min-max-func" 1 "Math.min and Math.max combination leads to constant result";
    PrecisionArg "oxc/number-arg-out-of-range" 1 "Radix or precision arguments of number-related functions should not exceed the limit";
    InvalidFetch "unicorn/no-invalid-fetch-options" 1 "Invalid fetch options.";
    InvalidRemove "unicorn/no-invalid-remove-event-listener" 1 "Invalid `removeEventListener` call.";
    UnnecessaryAwait "unicorn/no-unnecessary-await" 1 "Unexpected `await` on a non-Promise value";
    SinglePromise "unicorn/no-single-promise-in-promise-methods" 1 "Redundant single-element promise wrapper.";
    SetSize "unicorn/prefer-set-size" 1 "Use `Set#size` instead of converting a `Set` to an array and using its `length` property.";
    EnumDup "typescript/no-duplicate-enum-values" 1 "Duplicate enum value.";
    AsConst "typescript/prefer-as-const" 1 "Expected a `const` instead of a literal type assertion.";
    AssertChain "typescript/no-non-null-asserted-optional-chain" 1 "Optional chain expressions can return undefined by design: using a non-null assertion is unsafe and wrong.";
    GetterReturn "getter-return" 1 "Expected to always return a value in getter.";
    Thenable "unicorn/no-thenable" 1 "Do not add `then` to a class.";
    FallbackSpread "unicorn/no-useless-fallback-in-spread" 1 "Empty fallbacks in spreads are unnecessary";
    UselessSpread "unicorn/no-useless-spread" 1 "Using a spread operator here creates a new array unnecessarily.";
    NewArray "unicorn/no-new-array" 1 "Do not use `new Array(singleArgument)`.";
    NotNull "typescript/no-non-null-assertion" 0 "Forbidden non-null assertion.";
    DoubleBang "typescript/no-extra-non-null-assertion" 1 "extra non-null assertion";
    ThisAlias "typescript/no-this-alias" 1 "Unexpected aliasing of 'this' to local variable.";
    WrapperType "typescript/no-wrapper-object-types" 1 "Use the primitive type instead of its wrapper object.";
    TsComment "typescript/ban-ts-comment" 0 "Use \"@ts-expect-error\" instead of @ts-ignore, as \"@ts-ignore\" will do nothing if the following line is error-free.";
    DupAttr "react/jsx-no-duplicate-props" 0 "No duplicate props allowed.";
    ReactKey "react/jsx-key" 0 "Missing key prop for element in iterator.";
    TestOnly "jest/no-focused-tests" 0 "Unexpected focused test.";
    SkipTest "jest/no-disabled-tests" 0 "Disabled test.";
    StringTemplate "no-template-curly-in-string" 0 "Unexpected template string expression.";
    DoubleComp "oxc/double-comparisons" 1 "Unexpected double comparisons.";
    Erasing "oxc/erasing-op" 1 "Unexpected erasing operation. This expression will always evaluate to zero.";
    MissingThrow "oxc/missing-throw" 1 "Missing throw";
    Fallthrough "no-fallthrough" 0 "Expected a break before this case.";
    NoVoid "no-void" 0 "Expected 'undefined' instead of 'void'.";
    Increment "no-plusplus" 0 "Unary increment or decrement operator used.";
    Bitwise "no-bitwise" 0 "Unexpected use of bitwise operator.";
    Ternary "no-ternary" 0 "Unexpected use of ternary expression";
    Undefined "no-undefined" 0 "Unexpected use of `undefined`";
    ReturnAssign "no-return-assign" 0 "Return statement should not contain assignment.";
    ParameterAssign "no-param-reassign" 0 "Assignment to function parameter.";
    NoLabels "no-labels" 0 "Unexpected labeled statement.";
    ExtraSemi "no-extra-semi" 0 "Unnecessary semicolon.";
    NoContinue "no-continue" 0 "Unexpected use of `continue` statement.";
    NoEqNull "no-eq-null" 0 "Do not use `null` comparisons without type-checking operators.";
    NoNew "no-new" 0 "Do not use 'new' for side effects.";
    ConstructorReturn "no-constructor-return" 0 "Unexpected return statement in constructor.";
    NoConcat "no-useless-concat" 0 "Unexpected string concatenation of literals.";
    NoScriptUrl "no-script-url" 0 "Unexpected `javascript:` url";
    NoMultiAssign "no-multi-assign" 0 "Do not use chained assignment";
    NoReturn "no-useless-return" 0 "Unnecessary return statement.";
    NoNested "no-nested-ternary" 0 "Do not nest ternary expressions.";
    NoBoolTernary "no-unneeded-ternary" 0 "Unnecessary use of boolean literals in conditional expression";
    DefaultCase "default-case" 0 "Require `default` cases in `switch` statements.";
    DefaultLast "default-case-last" 0 "Enforce default clauses in switch statements to be last";
    DefaultParam "default-param-last" 0 "Default parameters should be last";
    MaxParams "max-params" 0 "Too many parameters.";
    NoDuplicateImports "no-duplicate-imports" 0 "Duplicate import.";
    NoPrototypeCalls "no-prototype-builtins" 0 "Avoid calling prototype methods on the target object.";
    NoEmptyFn "no-empty-function" 0 "Unexpected empty function";
    Shorthand "object-shorthand" 0 "Expected property shorthand.";
    Exponent "prefer-exponentiation-operator" 0 "Prefer `**` over `Math.pow`.";
    Radix "radix" 0 "Missing radix parameter.";
    AssignmentOp "operator-assignment" 0 "Use an assignment operator.";
    NoElse "no-else-return" 0 "Unnecessary `else` after `return`.";
    CallbackReturn "node/callback-return" 0 "Expected return with your callback function.";
    ExportsStyle "node/exports-style" 0 "Unexpected access to `exports`.";
    GlobalRequire "node/global-require" 0 "Unexpected require().";
    HandleErr "node/handle-callback-err" 0 "Expected error to be handled.";
    ExportsAssign "node/no-exports-assign" 0 "Unexpected assignment to 'exports'.";
    MixedRequires "node/no-mixed-requires" 0 "Do not mix 'require' and other declarations.";
    NewRequire "node/no-new-require" 0 "Unexpected use of `new` operator with `require`";
    PathConcat "node/no-path-concat" 0 "Use `path.join()` or `path.resolve()` instead of string concatenation";
    ProcessEnv "node/no-process-env" 0 "Disallowed usage of `process.env`.";
    SyncMethod "node/no-sync" 0 "Unexpected sync method.";
    TopAwait "node/no-top-level-await" 0 "Top-level `await` prevents this module from being loaded with `require(esm)`.";
    AlwaysReturn "promise/always-return" 0 "Each then() should return a value or throw";
    AvoidNew "promise/avoid-new" 0 "Avoid creating new promises";
    CatchOrReturn "promise/catch-or-return" 0 "Expected `catch` or `return`.";
    NoCallbackInPromise "promise/no-callback-in-promise" 0 "Avoid calling back inside of a promise";
    MultipleResolved "promise/no-multiple-resolved" 0 "Promise should not be resolved multiple times.";
    NoNesting "promise/no-nesting" 0 "Avoid nesting promises.";
    NewStatics "promise/no-new-statics" 0 "Do not use new on Promise statics.";
    PromiseInCallback "promise/no-promise-in-callback" 0 "Avoid using promises inside of callbacks.";
    ReturnFinally "promise/no-return-in-finally" 0 "Don't return in a finally callback";
    ReturnWrap "promise/no-return-wrap" 0 "Avoid wrapping return values in Promise.resolve";
    ParamNames "promise/param-names" 0 "Invalid Promise constructor parameter.";
    AwaitCallbacks "promise/prefer-await-to-callbacks" 0 "Prefer `async`/`await` to the callback pattern";
    AwaitThen "promise/prefer-await-to-then" 0 "Prefer await to then()/catch()/finally()";
    PreferCatch "promise/prefer-catch" 0 "Prefer `catch` to `then(a, b)` or `then(null, b)`";
    SpecOnly "promise/spec-only" 0 "Avoid using non-standard Promise methods.";
    ValidParams "promise/valid-params" 0 "Incorrect number of Promise arguments.";
    ApproxConstant "oxc/approx-constant" 0 "Approximate mathematical constant.";
    BadBitwise "oxc/bad-bitwise-operator" 0 "Bad bitwise operator";
    Misrefactored "oxc/misrefactored-assign-op" 0 "Misrefactored assign op. Variable appears on both sides of an assignment operation";
    NoAsync "oxc/no-async-await" 0 "async is not allowed";
    ConstEnum "oxc/no-const-enum" 0 "Unexpected const enum";
    NoChaining "oxc/no-optional-chaining" 0 "Optional chaining is not allowed.";
    RestProperties "oxc/no-rest-spread-properties" 0 "Object rest or spread properties are not allowed.";
    ExportThis "oxc/no-this-in-exported-function" 0 "`this` should not be used in exported functions";
    JAlias "jest/no-alias-methods" 0 "no-alias-methods";
    VAlias "vitest/no-alias-methods" 0 "no-alias-methods";
    JStrictEqual "jest/prefer-strict-equal" 0 "prefer-strict-equal";
    VStrictEqual "vitest/prefer-strict-equal" 0 "prefer-strict-equal";
    JLength "jest/prefer-to-have-length" 0 "prefer-to-have-length";
    VLength "vitest/prefer-to-have-length" 0 "prefer-to-have-length";
    JContain "jest/prefer-to-contain" 0 "prefer-to-contain";
    VContain "vitest/prefer-to-contain" 0 "prefer-to-contain";
    JToBe "jest/prefer-to-be" 0 "prefer-to-be";
    VToBe "vitest/prefer-to-be" 0 "prefer-to-be";
    JCalledWith "jest/prefer-called-with" 0 "prefer-called-with";
    VCalledWith "vitest/prefer-called-with" 0 "prefer-called-with";
    JMockTimes "jest/prefer-to-have-been-called-times" 0 "prefer-to-have-been-called-times";
    VMockTimes "vitest/prefer-to-have-been-called-times" 0 "prefer-to-have-been-called-times";
    JThrowMessage "jest/require-to-throw-message" 0 "require-to-throw-message";
    VThrowMessage "vitest/require-to-throw-message" 0 "require-to-throw-message";
    JCommentTest "jest/no-commented-out-tests" 0 "no-commented-out-tests";
    VCommentTest "vitest/no-commented-out-tests" 0 "no-commented-out-tests";
    JHooks "jest/no-hooks" 0 "no-hooks";
    VHooks "vitest/no-hooks" 0 "no-hooks";
    JPrefix "jest/no-test-prefixes" 0 "no-test-prefixes";
    VPrefix "vitest/no-test-prefixes" 0 "no-test-prefixes";
    JTodo "jest/prefer-todo" 0 "prefer-todo";
    VTodo "vitest/prefer-todo" 0 "prefer-todo";
    JMocks "jest/no-mocks-import" 0 "no-mocks-import";
    VMocks "vitest/no-mocks-import" 0 "no-mocks-import";
    VDisabled "vitest/no-disabled-tests" 0 "no-disabled-tests";
    VFocused "vitest/no-focused-tests" 0 "no-focused-tests";
    JComparison "jest/prefer-comparison-matcher" 0 "prefer-comparison-matcher";
    VComparison "vitest/prefer-comparison-matcher" 0 "prefer-comparison-matcher";
    JEquality "jest/prefer-equality-matcher" 0 "prefer-equality-matcher";
    VEquality "vitest/prefer-equality-matcher" 0 "prefer-equality-matcher";
    VOnce "vitest/prefer-called-once" 0 "prefer-called-once";
    VTimes "vitest/prefer-called-times" 0 "prefer-called-times";
    VStrictBool "vitest/prefer-strict-boolean-matchers" 0 "prefer-strict-boolean-matchers";
    VTruthy "vitest/prefer-to-be-truthy" 0 "prefer-to-be-truthy";
    VFalsy "vitest/prefer-to-be-falsy" 0 "prefer-to-be-falsy";
    VObjectTest "vitest/prefer-to-be-object" 0 "prefer-to-be-object";
    VNodeTest "vitest/no-import-node-test" 0 "no-import-node-test";
    VWarnTodo "vitest/warn-todo" 0 "warn-todo";
    ImportTypes "import/consistent-type-specifier-style" 0 "Prefer using a top-level type-only import instead of inline type specifiers.";
    ExportsLast "import/exports-last" 0 "Export statements should appear at the end of the file";
    ImportFirst "import/first" 0 "Import statements must come first";
    GroupExports "import/group-exports" 0 "Multiple named export declarations; consolidate all named exports into a single export declaration";
    MaxDeps "import/max-dependencies" 0 "Too many dependencies.";
    NewlineImport "import/newline-after-import" 0 "Expected empty line after import.";
    AbsolutePath "import/no-absolute-path" 0 "Do not import modules using an absolute path";
    Amd "import/no-amd" 0 "Do not use AMD `require` and `define` calls.";
    AnonymousDefault "import/no-anonymous-default-export" 0 "Unexpected anonymous default export.";
    CommonJs "import/no-commonjs" 0 "Expected import instead of require";
    NoDefaultExport "import/no-default-export" 0 "Prefer named exports";
    DuplicateModules "import/no-duplicates" 0 "Duplicate module.";
    DynamicRequire "import/no-dynamic-require" 0 "Expected a literal string or immutable template literal";
    EmptyNamed "import/no-empty-named-blocks" 0 "Unexpected empty named `import` block.";
    MutableExports "import/no-mutable-exports" 0 "Mutable export.";
    NamedDefault "import/no-named-default" 0 "Replace default import with named import.";
    NamedExport "import/no-named-export" 0 "Named exports are not allowed.";
    WildcardImport "import/no-namespace" 0 "Usage of namespaced aka wildcard \"*\" imports prohibited";
    NodeModules "import/no-nodejs-modules" 0 "Node.js builtin module.";
    ParentImport "import/no-relative-parent-imports" 0 "Relative imports from parent directories are not allowed";
    UnassignedImport "import/no-unassigned-import" 0 "Imported module should be assigned";
    WebpackLoader "import/no-webpack-loader-syntax" 0 "Unexpected webpack loader syntax.";
    PreferDefault "import/prefer-default-export" 0 "Prefer default export on a file with single export.";
    Unambiguous "import/unambiguous" 0 "This module could be mistakenly parsed as script instead of module";
    MaxClasses "max-classes-per-file" 0 "File has too many classes.";
    MaxLines "max-lines" 0 "File has too many lines.";
    InlineComment "no-inline-comments" 0 "Unexpected comment inline with code";
    MultiStr "no-multi-str" 0 "Unexpected multi string.";
    WarningComment "no-warning-comments" 0 "Unexpected warning comment.";
    DivRegex "no-div-regex" 0 "A regular expression literal can be confused with '/='.";
    RegexSpaces "no-regex-spaces" 0 "Multiple consecutive spaces are hard to count.";
    NamedCapture "prefer-named-capture-group" 0 "Capture group should be named.";
    UnicodeRegex "require-unicode-regexp" 0 "Use the 'u' flag.";
    SymbolDescription "symbol-description" 0 "Expected Symbol to have a description.";
    Bom "unicode-bom" 0 "Unexpected Unicode BOM (Byte Order Mark)";
    ImpliedEval "no-implied-eval" 0 "Implied eval. Consider passing a function instead of a string.";
    ExtendNative "no-extend-native" 0 "Native prototype is read-only.";
    NumericLiterals "prefer-numeric-literals" 0 "Prefer numeric literals.";
    PropJsx "react_perf/jsx-no-jsx-as-prop" 0 "JSX attribute values should not contain other JSX.";
    PropArray "react_perf/jsx-no-new-array-as-prop" 0 "JSX attribute values should not contain Arrays created in the same scope.";
    PropFunc "react_perf/jsx-no-new-function-as-prop" 0 "JSX attribute values should not contain functions created in the same scope.";
    PropObject "react_perf/jsx-no-new-object-as-prop" 0 "JSX attribute values should not contain objects created in the same scope.";
    FontDisplay "nextjs/google-font-display" 0 "A font-display parameter is missing (adding `&display=optional` is recommended).";
    Preconnect "nextjs/google-font-preconnect" 0 "`rel=\"preconnect\"` is missing from Google Font.";
    InlineScript "nextjs/inline-script-id" 0 "`next/script` components with inline content must specify an `id` attribute.";
    Analytics "nextjs/next-script-for-ga" 0 "Prefer `next/script` component when using the inline script for Google Analytics.";
    ModuleVar "nextjs/no-assign-module-variable" 0 "Do not assign to the variable `module`.";
    ClientAsync "nextjs/no-async-client-component" 0 "Prevent client components from being async functions.";
    Interactive "nextjs/no-before-interactive-script-outside-document" 0 "next/script's `beforeInteractive` strategy should not be used outside of `pages/_document.js`";
    CssTag "nextjs/no-css-tags" 0 "Do not include stylesheets manually.";
    DocumentImport "nextjs/no-document-import-in-page" 0 "`<Document />` from `next/document` should not be imported outside of `pages/_document.js`. See: https://nextjs.org/docs/messages/no-document-import-in-page";
    MultiHead "nextjs/no-duplicate-head" 0 "Do not include multiple instances of `<Head/>`";
    HeadElement "nextjs/no-head-element" 0 "Do not use `<head>` element. Use `<Head />` from `next/head` instead.";
    HeadImport "nextjs/no-head-import-in-document" 0 "Prevent usage of `next/head` in `pages/_document.js`.";
    HtmlLink "nextjs/no-html-link-for-pages" 0 "Do not use `<a>` elements to navigate between Next.js pages.";
    ImgElement "nextjs/no-img-element" 0 "Using `<img>` could result in slower LCP and higher bandwidth.";
    CustomFont "nextjs/no-page-custom-font" 0 "Custom fonts not added in `pages/_document.js` will only load for a single page. This is discouraged.";
    ScriptHead "nextjs/no-script-component-in-head" 0 "Prevent usage of `next/script` in `next/head` component.";
    StyledJsx "nextjs/no-styled-jsx-in-document" 0 "`styled-jsx` should not be used in `pages/_document.js`";
    TitleHead "nextjs/no-title-in-document-head" 0 "Prevent usage of `<title>` with `Head` component from `next/document`.";
    NextTypo "nextjs/no-typos" 0 "Misspelled Next.js data function.";
    Polyfill "nextjs/no-unwanted-polyfillio" 0 "Using polyfill.io is a security risk due to a supply chain attack in 2024.";
    SyncScript "nextjs/no-sync-scripts" 0 "Prevent synchronous scripts.";
    BanTslint "typescript/ban-tslint-comment" 0 "TSLint directive.";
    PreferExpect "typescript/prefer-ts-expect-error" 0 "Enforce using `@ts-expect-error` over `@ts-ignore`";
    DynamicDelete "typescript/no-dynamic-delete" 0 "Do not delete dynamically computed property keys.";
    NoNamespace "typescript/no-namespace" 0 "ES2015 module syntax is preferred over namespaces.";
    UnsafeFunction "typescript/no-unsafe-function-type" 0 "The `Function` type accepts any function-like value.";
    VarRequires "typescript/no-var-requires" 0 "Require statement not part of import statement.";
    RequireImports "typescript/no-require-imports" 0 "Expected \"import\" statement instead of \"require\" call";
    ImportTypeEffects "typescript/no-import-type-side-effects" 0 "TypeScript will only remove the inline type specifiers which will leave behind a side effect import at runtime.";
    TypeConstraint "typescript/no-unnecessary-type-constraint" 0 "Unnecessary constraint.";
    EnumInitial "typescript/prefer-enum-initializers" 0 "Missing enum initializer.";
    EnumLiteral "typescript/prefer-literal-enum-member" 0 "Explicit enum values must only be literal values (string, number, boolean, etc.).";
    NonNullCoalesce "typescript/no-non-null-asserted-nullish-coalescing" 0 "'Disallow non-null assertions in the left operand of a nullish coalescing operator";
    EmptyInterface "typescript/no-empty-interface" 0 "an empty interface is equivalent to `{}`";
}
use Rule::*;
impl Rule {
    pub fn category(self) -> &'static str {
        match self {
            DecimalEscape | MisleadingClass | BackReference | UnusedLabel | ConstComparisons
            | Recursive | Uninvoked | MisusedNew | ParameterProperty | Merging | EmptyExport
            | Namespace | TripleSlash | AwaitPromise | UselessLength | StartsEnds | Debugger
            | Eval | Unused | ConstAssign | FnAssign | ClassAssign | ImportAssign | Shadow
            | SelfAssign | Nan | NegZero | Typeof | Condition | CondAssign | Direction
            | DupeKeys | DupeCase | DupeElse | Sparse | Unreachable | AsyncExecutor | NewSymbol
            | ObjCalls | Caller | Iterator | DeleteVar | UnsafeNegation | With | EmptyPattern
            | EmptyStatic | EmptyClass | ControlRegex | UnneededEscape | RegExp | RequireYield
            | UselessCatch | ExtraBool | RedundantRename | EmptyFile | CtorSuper | SuperOrder
            | ClassDuplicate | UnusedField | CatchAssign | GlobalAssign | ConstantBinary
            | Precision | Setter | Unassigned | Finally | Optional | UnusedExpression
            | Irregular | ArrayArguments | ObjectComparison | CharAt | Sequence | ReplaceAll
            | MatchAll | MinMax | PrecisionArg | InvalidFetch | InvalidRemove
            | UnnecessaryAwait | SinglePromise | SetSize | EnumDup | AsConst | AssertChain
            | GetterReturn | Thenable | FallbackSpread | UselessSpread | NewArray | DoubleBang
            | ThisAlias | WrapperType | DupAttr | ReactKey | TestOnly | SkipTest | DoubleComp
            | Erasing | MissingThrow | NoCallbackInPromise | NewStatics | ValidParams
            | JThrowMessage | VThrowMessage | VDisabled | VFocused | VWarnTodo | FontDisplay
            | Preconnect | InlineScript | Analytics | ModuleVar | ClientAsync | Interactive
            | CssTag | DocumentImport | MultiHead | HeadElement | HeadImport | HtmlLink
            | ImgElement | CustomFont | ScriptHead | StyledJsx | TitleHead | NextTypo
            | Polyfill | SyncScript => "correctness",
            Console | Alert | Empty | Any | Var | Proto | NotNull | NoVoid | Increment
            | Bitwise | Undefined | ParameterAssign | NoEqNull | DefaultCase | NoEmptyFn
            | HandleErr | NewRequire | PathConcat | ProcessEnv | TopAwait | CatchOrReturn
            | SpecOnly | BadBitwise | NoAsync | ConstEnum | NoChaining | RestProperties | Amd
            | CommonJs | NoDefaultExport | DynamicRequire | ParentImport | WebpackLoader
            | Unambiguous | DivRegex | RegexSpaces | Bom | DynamicDelete | NoNamespace
            | VarRequires | RequireImports | ImportTypeEffects | EnumLiteral => "restriction",
            PreferConst | FunctionConstructor | StringTemplate | Ternary | ReturnAssign
            | NoLabels | ExtraSemi | NoContinue | NoScriptUrl | NoMultiAssign | NoNested
            | DefaultLast | DefaultParam | MaxParams | NoDuplicateImports | Shorthand
            | Exponent | AssignmentOp | CallbackReturn | ExportsStyle | GlobalRequire
            | MixedRequires | SyncMethod | AvoidNew | NoNesting | ReturnWrap | ParamNames
            | AwaitCallbacks | AwaitThen | PreferCatch | JAlias | VAlias | JStrictEqual
            | VStrictEqual | JLength | VLength | JContain | VContain | JToBe | VToBe
            | JCalledWith | VCalledWith | JMockTimes | VMockTimes | JHooks | VHooks | JPrefix
            | VPrefix | JTodo | VTodo | JMocks | VMocks | JComparison | VComparison | JEquality
            | VEquality | VOnce | VTimes | VStrictBool | VTruthy | VFalsy | VObjectTest
            | VNodeTest | ImportTypes | ExportsLast | ImportFirst | GroupExports
            | NewlineImport | AnonymousDefault | DuplicateModules | MutableExports
            | NamedDefault | NamedExport | WildcardImport | NodeModules | PreferDefault
            | MultiStr | NamedCapture | NumericLiterals | BanTslint | EmptyInterface => "style",
            SelfCompare | Eq | NewObject | ArrayConstructor | Wrapper | ThrowLiteral
            | TsComment | Fallthrough | ConstructorReturn | NoReturn | NoPrototypeCalls | Radix
            | NoElse | MaxDeps | MaxClasses | MaxLines | InlineComment | WarningComment
            | UnicodeRegex | SymbolDescription | PreferExpect | UnsafeFunction | EnumInitial => {
                "pedantic"
            }
            Undef | ReturnFinally => "nursery",
            NoNew | NoConcat | NoBoolTernary | ExportsAssign | AlwaysReturn | MultipleResolved
            | PromiseInCallback | ApproxConstant | Misrefactored | ExportThis | JCommentTest
            | VCommentTest | AbsolutePath | EmptyNamed | UnassignedImport | ImpliedEval
            | ExtendNative | TypeConstraint | NonNullCoalesce => "suspicious",
            PropJsx | PropArray | PropFunc | PropObject => "perf",
        }
    }
    pub fn fix_kind(self) -> &'static str {
        match self {
            DuplicateModules | EmptyNamed | NewlineImport => "conditional_fix",
            NextTypo | Increment | Typeof | UnsafeNegation => "conditional_suggestion",
            ParameterProperty | TsComment | ImportTypeEffects | TypeConstraint | EnumInitial
            | NonNullCoalesce => "conditional_suggestion",
            AssertChain | PreferExpect => "fixable_suggestion",
            Any => "conditional_fix",
            BanTslint | Bom => "fixable_fix",
            RegexSpaces => "fixable_suggestion",
            NumericLiterals => "conditional_fix",
            DivRegex => "fixable_suggestion",
            Debugger => "fixable_suggestion",
            TestOnly | VFocused | JStrictEqual | VStrictEqual | JContain | VContain
            | JCalledWith | VCalledWith | JToBe | VToBe | JEquality | VEquality | VNodeTest
            | VStrictBool | VTruthy | VFalsy => "conditional_suggestion",
            JAlias | VAlias | JLength | VLength | JMockTimes | VMockTimes | JComparison
            | VComparison | JPrefix | VPrefix | VOnce | VTimes | JTodo | VTodo | VObjectTest => {
                "conditional_fix"
            }
            ExportsAssign | NewStatics => "fixable_fix",
            BadBitwise | Misrefactored | ApproxConstant | PreferCatch | NoEmptyFn => {
                "conditional_suggestion"
            }
            Console => "conditional_suggestion",
            ImportTypes | ExtraBool => "conditional_safe_fix_or_suggestion",
            Eq | Radix => "conditional_dangerous_fix",
            ConstEnum | RedundantRename | Namespace | EmptyExport | UnneededEscape
            | WrapperType | DoubleBang | AsConst | PreferConst | NoReturn | Shorthand => {
                "conditional_fix"
            }
            _ => "none",
        }
    }

    pub fn name(self) -> &'static str {
        RULES[self as usize].1
    }
    pub fn parse(name: &str) -> Option<Self> {
        let name = name.strip_prefix("eslint/").unwrap_or(name);
        if name == "no-new-object" {
            return Some(NewObject);
        }
        let normalized = name
            .replace("@typescript-eslint/", "typescript/")
            .replace("react-perf/", "react_perf/")
            .replace("@next/next/", "nextjs/");
        RULES
            .iter()
            .find(|r| {
                r.1 == normalized
                    || (matches!(r.0, Unused | ArrayConstructor)
                        && normalized.strip_prefix("typescript/") == Some(r.1))
            })
            .map(|r| r.0)
    }
}
pub(super) struct Checks<'a, 'b> {
    pub f: &'a File<'b>,
    pub path: &'a std::path::Path,
    pub opts: &'a Options,
    pub out: Vec<Finding>,
    pub disabled: Vec<(Range<usize>, Option<String>)>,
}
impl Checks<'_, '_> {
    pub fn level(&self, r: Rule) -> u8 {
        if let Some(level) = self.opts.levels[r as usize] {
            return level;
        }
        RULES[r as usize].2
    }
    pub fn emit(
        &mut self,
        rule: Rule,
        range: Range<usize>,
        message: impl Into<Cow<'static, str>>,
        fix: Option<(Range<usize>, &'static str)>,
    ) {
        let level = self.level(rule);
        if level == 0
            || self.disabled.iter().any(|(span, r)| {
                span.contains(&range.start) && r.as_deref().is_none_or(|r| r == rule.name())
            })
        {
            return;
        }
        self.out.push(Finding {
            secondary: Vec::new(),
            rule: Some(rule.name().into()),
            level,
            range,
            message: message.into(),
            fix: fix.map(|(span, text)| (span, text.into())),
        })
    }
    pub fn pair(
        &mut self,
        rule: Rule,
        first: Range<usize>,
        second: Range<usize>,
        message: impl Into<Cow<'static, str>>,
    ) {
        let n = self.out.len();
        self.emit(rule, first, message, None);
        if self.out.len() > n {
            self.out[n].secondary.push(second)
        }
    }
    pub fn warn(&mut self, r: Rule, range: Range<usize>) {
        self.emit(r, range, RULES[r as usize].3, None)
    }
    pub(super) fn one(&mut self, r: Rule, i: usize) {
        self.warn(r, self.f.t[i].range())
    }
    pub fn directives(&mut self) -> super::Result<()> {
        let f = self.f;
        for range in &f.comments {
            let text = f.src[range.clone()]
                .trim_start_matches('/')
                .trim_matches('*')
                .trim_end_matches("*/")
                .trim();
            if f.ts || self.level(BanTslint) > 0 {
                self.type_comment(range.clone())?;
            }
            if self.opts.no_inline {
                continue;
            }
            let Some(cmd) = text
                .strip_prefix("eslint-")
                .or_else(|| text.strip_prefix("oxlint-"))
            else {
                continue;
            };
            let (action, names) = cmd.split_once(char::is_whitespace).unwrap_or((cmd, ""));
            let names = names.split("--").next().unwrap().trim();
            let line = || f.src[..range.start].rfind('\n').map_or(0, |p| p + 1);
            let eol = |n: usize| f.src[n..].find('\n').map_or(f.src.len(), |p| p + n);
            let span = match action {
                "disable-line" => line()..eol(range.end),
                "disable-next-line" => {
                    let n = (eol(range.end) + 1).min(f.src.len());
                    n..eol(n)
                }
                "disable" => range.end..usize::MAX,
                "enable" => {
                    for (r, rule) in &mut self.disabled {
                        if r.end == usize::MAX
                            && (names.is_empty()
                                || names.split(',').any(|x| Some(canonical(x.trim())) == *rule))
                        {
                            r.end = range.start
                        }
                    }
                    continue;
                }
                _ => continue,
            };
            if names.is_empty() {
                self.disabled.push((span, None))
            } else {
                for name in names.split(',') {
                    self.disabled
                        .push((span.clone(), Some(canonical(name.trim()))))
                }
            }
        }
        Ok(())
    }
    pub fn visit(&mut self) {
        let f = self.f;
        if f.t.is_empty() {
            self.warn(EmptyFile, 0..0)
        }
        let mut has_declarations = false;
        for (i, t) in f.t.iter().enumerate() {
            let s = f.at(i);
            let a = f.at(i + 1);
            let b = f.at(i + 2);
            let p = f.prev(i);
            if f.ts
                && (matches!(s, "interface" | "class" | "module")
                    || s == "export" && a == "{" && b == "}")
            {
                has_declarations = true
            }
            self.additional(i, s, a, b, p);
            match t.kind {
                Kind::Regex => {
                    self.regex(i);
                    continue;
                }
                Kind::String => {
                    if s.contains("\\8") || s.contains("\\9") {
                        self.decimal_escape(i)
                    }
                    if s.contains("\u{24}{") {
                        self.one(StringTemplate, i)
                    }
                    if s.contains("\\!") || s.contains("\\#") || s.contains("\\?") {
                        self.one(UnneededEscape, i)
                    }
                    continue;
                }
                Kind::Tag | Kind::Text | Kind::Number => continue,
                _ => {}
            }
            if s == "then" {
                if p == "." && a == "=" && i >= 2 {
                    let mut start = i - 2;
                    while start > 1 && f.prev(start) == "." {
                        start -= 2
                    }
                    self.warn(Thenable, f.span(start, i + 1))
                } else if matches!(p, "{" | "}" | "," | ";" | "static" | "async")
                    && (a == ":" || a == "(" && f.at(f.after(i + 1)) == "{")
                {
                    self.one(Thenable, i)
                }
            }
            if t.kind == Kind::Name && f.property(i) {
                continue;
            }
            match s {
                "!" if f.ts && self.postfix_assertion(i) => {}
                "!" if a == "!" => {
                    if p != "!" {
                        self.negated_relation(i)
                    }
                    self.boolean_cast(i)
                }
                "debugger" if a != "(" => self.debugger(i),
                "eval" if !matches!(p, "function" | "let" | "const" | "var") => self.one(Eval, i),
                "..." => self.spread(i),
                "get"
                    if !f.ts
                        && f.name(i + 1)
                        && b == "("
                        && f.at(i + 3) == ")"
                        && f.at(i + 4) == "{" =>
                {
                    self.getter(i + 2, i + 4)
                }
                "alert" | "confirm" | "prompt" if a == "(" => self.one(Alert, i),
                "var" => self.one(Var, i),
                "void" if !f.ts || p != ":" => self.one(NoVoid, i),
                "undefined" if !(a == "(" && f.at(f.after(i + 1)) == "{") => self.one(Undefined, i),
                "++" | "--" if self.level(Increment) > 0 => self.update_operator(i),
                "&" | "|" | "^" | "~" | "<<" | ">>" | ">>>" if !f.ts => {
                    self.one(Bitwise, i);
                    if s == "&" && a == "0" && matches!(b, ")" | ";" | "," | "}" | "") {
                        self.warn(Erasing, f.span(i.saturating_sub(1), i + 2))
                    }
                }
                "?" if i > 0 && !matches!(a, ":" | "," | ")" | ";" | "." | "") => {
                    let start = super::constants::before(f, i);
                    if start < i {
                        if self.level(Ternary) != 0 {
                            self.warn(
                                Ternary,
                                f.span(
                                    start,
                                    f.until(i + 1, f.t.len(), &[";", ",", "}", ")", "]"]),
                                ),
                            );
                        }
                        self.condition(start, i, false)
                    }
                }
                "with" if a == "(" => self.one(With, i),
                "throw"
                    if f.t
                        .get(i + 1)
                        .is_some_and(|x| matches!(x.kind, Kind::String | Kind::Number)) =>
                {
                    self.one(ThrowLiteral, i + 1)
                }
                "this"
                    if f.ts
                        && matches!(p, "=" | "||=" | "&&=" | "??=")
                        && self.level(ThisAlias) > 0 =>
                {
                    self.alias_this(i)
                }
                "any" if f.ts && self.level(Any) > 0 => self.explicit_any(i),
                "Number" | "String" | "Boolean" | "Object" | "Symbol" | "BigInt"
                    if f.ts && self.level(WrapperType) > 0 =>
                {
                    self.wrapper_type(i)
                }
                "constructor" if f.ts && a == "(" && f.at(f.after(i + 1)) == ":" => {
                    let parent = t.parent as usize;
                    if f.prev(parent) == "=" {
                        self.one(MisusedNew, i)
                    }
                }
                "new" => match a {
                    "Promise" if b == "(" && f.at(i + 3) == "async" => {
                        self.one(AsyncExecutor, i + 3)
                    }

                    "Function" => self.one(FunctionConstructor, i + 1),
                    "String" | "Number" | "Boolean" => self.one(Wrapper, i + 1),
                    "Symbol" | "BigInt" => self.emit(
                        NewSymbol,
                        t.range(),
                        format!("`{a}` cannot be called as a constructor."),
                        None,
                    ),
                    "Error" | "TypeError" | "RangeError"
                        if matches!(p, "" | "{" | ";" | "}")
                            && b == "("
                            && f.at(f.after(i + 2)) == ";" =>
                    {
                        self.warn(MissingThrow, f.span(i, f.after(i + 2)))
                    }
                    _ => {}
                },
                "Array" if a == "(" => {
                    let end = f.t[i + 1].pair;
                    if end == i + 2 || f.until(i + 2, end, &[","]) < end {
                        self.one(ArrayConstructor, i)
                    } else if p == "new" {
                        self.warn(NewArray, f.span(i - 1, end + 1));
                        if end == i + 3
                            && f.t[i + 2].kind == Kind::Number
                            && f.at(end + 1) == "."
                            && f.at(end + 3) == "("
                        {
                            let arg = end + 4;
                            if f.at(arg) == "function" || f.at(f.after(arg)) == "=>" {
                                self.pair(
                                    Uninvoked,
                                    f.t[end + 2].range(),
                                    f.span(i - 1, end + 1),
                                    RULES[Uninvoked as usize].3,
                                );
                            }
                        }
                    }
                }
                "arguments" if a == "." && matches!(b, "caller" | "callee") => self.emit(
                    Caller,
                    f.t[i + 2].range(),
                    format!("Do not use `arguments.{b}`."),
                    None,
                ),
                "." | "?." if a == "__iterator__" => {
                    self.warn(Iterator, f.span(i.saturating_sub(1), i + 2))
                }
                "." | "?." if a == "__proto__" => self.one(Proto, i + 1),
                "delete" if f.name(i + 1) && !matches!(b, "." | "[" | "?." | "(") => {
                    self.warn(DeleteVar, f.span(i, i + 2))
                }
                "!" if !matches!(p, "!" | "typeof" | "void" | "~") => self.negated_relation(i),
                "as" if a == p => self.redundant_name(i),
                "RegExp" if a == "(" => self.regexp_constructor(i + 2),
                "==" | "!=" | "===" | "!==" | "<" | ">" | "<=" | ">=" if i > 0 && !a.is_empty() => {
                    self.compare(i)
                }
                "=" if i > 0
                    && matches!(p, "]" | "}")
                    && matches!(a, "[" | "{")
                    && self.level(SelfAssign) > 0 =>
                {
                    let open = f.t[i - 1].pair;
                    if f.at(open) == a
                        && matches!(f.prev(open), "" | ";" | "(" | "{" | "}" | "," | "=")
                    {
                        self.assignment_pattern(open, i + 1)
                    }
                }
                "=" | "&&=" | "||=" | "??="
                    if i > 0
                        && !self.opts.native.skip_self_props
                        && (matches!(p, "]")
                            || matches!(f.at(i.wrapping_sub(2)), "." | "?.")
                            || f.at(i.wrapping_sub(2)) == "#") =>
                {
                    self.self_member(i)
                }
                "=" | "&&=" | "||=" | "??="
                    if i > 0
                        && p == a
                        && f.name(i + 1)
                        && !matches!(
                            f.at(i.wrapping_sub(2)),
                            "." | "#" | "?." | "let" | "var" | "const"
                        )
                        && matches!(b, ";" | "," | ")" | "}" | "") =>
                {
                    self.emit(
                        SelfAssign,
                        f.t[i + 1].range(),
                        RULES[SelfAssign as usize].3,
                        None,
                    )
                }
                "if" | "while" | "for" | "switch" if a == "(" => self.control(i),
                "{" => {
                    if a == "}" {
                        if self.empty_binding(i, true) {
                            self.warn(EmptyPattern, f.span(i, i + 2))
                        }
                        if f.src[t.end..f.t[i + 1].start].trim().is_empty() {
                            if p == "static" {
                                self.warn(EmptyStatic, f.span(i - 1, i + 2))
                            }
                            if matches!(p, "try" | "else" | "finally" | "do")
                                || p == ")"
                                    && matches!(
                                        f.prev(f.t[i - 1].pair),
                                        "for" | "if" | "while" | "catch" | "switch"
                                    )
                            {
                                self.warn(Empty, f.span(i, i + 2))
                            }
                        }
                    } else if matches!(p, "=" | "(" | "," | "return" | "[" | ":" | "default") {
                        self.object(i)
                    }
                }
                "[" if a == "]" && self.empty_binding(i, false) => self.emit(
                    EmptyPattern,
                    f.span(i, i + 2),
                    "Empty array binding pattern",
                    None,
                ),
                "[" if matches!(p, "=" | "(" | "," | "return" | "[" | ":" | "=>" | "" | ";") => {
                    let after = t.pair + 1;
                    if f.at(after) == "="
                        || f.at(after) == ")" && f.at(after + 1) == "=>"
                        || p == "(" && f.at(i.wrapping_sub(2)) == "function"
                    {
                        continue;
                    }
                    let mut j = i + 1;
                    while j < t.pair {
                        if f.at(j) == "," && matches!(f.prev(j), "[" | ",") {
                            self.warn(Sparse, f.t[j].start..f.t[j].start)
                        }
                        j = f.after(j)
                    }
                }
                "return" | "break" | "continue" | "throw" => self.jump(i),
                "catch"
                    if a == "("
                        && f.at(i + 3) == ")"
                        && f.at(i + 4) == "{"
                        && f.at(i + 5) == "throw"
                        && f.at(i + 6) == b
                        && matches!(f.at(i + 7), ";" | "}")
                        && f.t[i + 4].pair <= i + 8 =>
                {
                    self.pair(
                        UselessCatch,
                        f.t[i + 2].range(),
                        f.span(i + 5, f.t[i + 4].pair),
                        RULES[UselessCatch as usize].3,
                    )
                }
                "function" if a == "*" => {
                    let j = i + 2 + usize::from(f.name(i + 2));
                    let body = f.after(j);
                    if f.at(body) == "{"
                        && f.t[body].pair > body + 1
                        && !(body + 1..f.t[body].pair).any(|k| f.at(k) == "yield")
                    {
                        self.warn(RequireYield, f.span(i, j))
                    }
                }
                "*" | "&" if a == "0" && matches!(b, ")" | ";" | "," | "}" | "") => {
                    self.warn(Erasing, f.span(i.saturating_sub(1), i + 2))
                }
                ";" if p == ";" && f.at(i.wrapping_sub(2)) != "(" => self.one(ExtraSemi, i),
                ":" if i > 0 => {
                    if p.trim_matches(['\'', '"']) == a {
                        self.redundant_name(i)
                    }
                    if f.name(i - 1) {
                        self.label(i)
                    }
                }
                _ => {}
            }
        }
        if self.opts.levels[NoContinue as usize..=NoElse as usize]
            .iter()
            .any(|v| matches!(v, Some(1 | 2)))
        {
            self.optional()
        }
        if has_declarations {
            self.declarations()
        }
        if f.jsx {
            self.jsx()
        }
    }
    fn regex(&mut self, i: usize) {
        let f = self.f;
        let s = f.at(i);
        let base = f.t[i].start;
        let end = s.rfind('/').unwrap_or(s.len());
        self.pattern(i, &s[1..end], &s[end..]);
        let mut class = false;
        let mut k = 1;
        let mut controls = Vec::new();
        while k < end {
            let from = k;
            let c = s[k..].chars().next().unwrap();
            k += c.len_utf8();
            let is_control = match c {
                '[' if !class => {
                    class = true;
                    if s.as_bytes().get(k) == Some(&b']') {
                        self.warn(EmptyClass, base + from..base + k + 1)
                    }
                    false
                }
                ']' => {
                    class = false;
                    false
                }
                '\\' if k < end => {
                    let ch = s[k..].chars().next().unwrap();
                    k += ch.len_utf8();
                    if class && matches!(ch, '[' | '/') && !s[end..].contains('v') {
                        let r = base + from..base + k;
                        self.emit(
                            UnneededEscape,
                            r.clone(),
                            format!("Unnecessary escape character '{ch}'"),
                            Some((r.start..r.start + 1, "")),
                        )
                    }
                    let n = match ch {
                        'x' => 2,
                        'u' => 4,
                        _ => 0,
                    };
                    if n != 0
                        && s.get(k..k + n)
                            .is_some_and(|v| v.bytes().all(|b| b.is_ascii_hexdigit()))
                    {
                        k += n;
                        u32::from_str_radix(&s[k - n..k], 16).is_ok_and(|v| v < 32)
                    } else {
                        ch.is_control() && ch.is_ascii()
                    }
                }
                _ => c.is_control() && c.is_ascii(),
            };
            if is_control {
                controls.push(base + from..base + k)
            }
        }
        if let Some(span) = controls.first() {
            if controls.len() > 1 {
                self.pair(
                    ControlRegex,
                    span.clone(),
                    controls[1].clone(),
                    "Unexpected control characters",
                )
            } else {
                self.emit(
                    ControlRegex,
                    span.clone(),
                    "Unexpected control character",
                    None,
                )
            }
        }
    }

    fn spread(&mut self, i: usize) {
        let f = self.f;
        if f.at(i + 1) == "(" {
            let end = f.t[i + 1].pair;
            if end >= i + 6
                && matches!(f.at(end - 3), "||" | "??")
                && f.until(i + 2, end - 3, &["?", ",", "=>", "="]) == end - 3
                && f.at(end - 2) == "{"
                && f.at(end - 1) == "}"
                && matches!(f.prev(i), "{" | ",")
            {
                self.warn(FallbackSpread, f.span(i, end + 1))
            }
        }
        if f.prev(i) == "["
            && f.at(i.wrapping_sub(2)) == "("
            && matches!(
                f.at(i.wrapping_sub(3)),
                "Set" | "Map" | "WeakSet" | "WeakMap"
            )
            && f.at(i.wrapping_sub(4)) == "new"
        {
            let end = f.t[i - 1].pair;
            if f.at(end + 1) == ")" && f.until(i + 1, end, &[","]) + 1 >= end {
                self.emit(UselessSpread,f.t[i].range(),format!("`{}` accepts an iterable, so it's unnecessary to convert the iterable to an array.",f.at(i-3)),None)
            }
        }
        if f.prev(i) == "[" && f.at(i.wrapping_sub(2)) == "of" {
            let end = f.t[i - 1].pair;
            if f.at(end + 1) == ")" && f.until(i + 1, end, &[","]) == end {
                self.one(UselessSpread, i)
            }
        }
    }

    // True when a block cannot reach its end without a value or throw.
    pub(super) fn returns(f: &File<'_>, open: usize, implicit: bool) -> bool {
        let end = f.t[open].pair;
        let mut j = open + 1;
        while j < end {
            match f.at(j) {
                "return" | "throw" if !matches!(f.prev(j), ")" | "else") => {
                    return implicit || !matches!(f.at(j + 1), ";" | "}") && !f.newline(j + 1)
                }
                "if" if f.at(j + 1) == "(" => {
                    let yes = f.after(j + 1);
                    let no = f.after(yes) + 1;
                    if f.at(yes) == "{"
                        && f.at(no - 1) == "else"
                        && f.at(no) == "{"
                        && Self::returns(f, yes, implicit)
                        && Self::returns(f, no, implicit)
                    {
                        return true;
                    }
                }
                "switch" if f.at(j + 1) == "(" && f.at(f.after(j + 1)) == "{" => {
                    let body = f.after(j + 1);
                    let mut k = body + 1;
                    let mut has_default = false;
                    let mut exits = false;
                    let mut complete = true;
                    while k < f.t[body].pair {
                        match f.at(k) {
                            "case" | "default" => {
                                has_default |= f.at(k) == "default";
                                exits = false
                            }
                            "break" | "continue" if !exits => complete = false,
                            "return" | "throw" if !matches!(f.prev(k), ")" | "else") => {
                                if !implicit
                                    && (matches!(f.at(k + 1), ";" | "}") || f.newline(k + 1))
                                {
                                    complete = false
                                }
                                exits = true
                            }
                            _ => {}
                        }
                        k = f.after(k);
                    }
                    if has_default && complete && exits {
                        return true;
                    }
                }
                "try" if f.at(j + 1) == "{" => {
                    let next = f.after(j + 1);
                    let catch = if f.at(next + 1) == "(" {
                        f.after(next + 1)
                    } else {
                        next + 1
                    };
                    if Self::returns(f, j + 1, implicit)
                        && (f.at(next) != "catch"
                            || f.at(catch) == "{" && Self::returns(f, catch, implicit))
                    {
                        return true;
                    }
                }
                _ => {}
            }
            j = f.after(j)
        }
        false
    }

    fn compare(&mut self, i: usize) {
        let f = self.f;
        let op = f.at(i);
        let l = f.prev(i);
        let r = f.at(i + 1);
        let left = i - 1;
        if matches!(op, "==" | "!=" | "===" | "!==") {
            self.constant_comparison(i);
            self.equal_operator(i)
        }
        if l == "0" && f.prev(left) == "-" || r == "-" && f.at(i + 2) == "0" {
            self.emit(
                NegZero,
                f.span(
                    if r == "-" {
                        left
                    } else {
                        left.saturating_sub(1)
                    },
                    i + 2 + usize::from(r == "-"),
                ),
                format!("Do not use the {op} operator to compare against -0."),
                None,
            )
        }
        if l == r && f.name(left) && f.prev(left) != "." && !matches!(f.at(i + 2), "." | "(" | "[")
        {
            self.one(SelfCompare, i)
        }
        if matches!(op, "===" | "!==" | "==" | "!=") {
            self.typeof_test(i);
        }
        if f.at(i + 2) == "||"
            && f.at(i + 3) == l
            && f.at(i + 5) == r
            && matches!(
                (op, f.at(i + 4)),
                ("<", "===") | (">", "===") | ("<", ">") | (">", "<")
            )
        {
            self.warn(DoubleComp, f.span(i - 1, i + 6))
        }
    }
    fn object(&mut self, i: usize) {
        let f = self.f;
        let end = f.t[i].pair;
        let mut keys = HashMap::new();
        let mut j = i + 1;
        while j < end {
            if matches!(f.at(j + 1), ":" | "," | "}" | "(")
                && matches!(f.t[j].kind, Kind::Name | Kind::Number | Kind::String)
            {
                let name = f.at(j).trim_matches(['\'', '"']);
                if let Some(first) = keys.insert(name, f.t[j].range()) {
                    self.pair(
                        DupeKeys,
                        first,
                        f.t[j].range(),
                        format!("Duplicate key '{name}'"),
                    )
                }
            }
            j = f.until(j, end, &[","]) + 1
        }
    }
    fn control(&mut self, i: usize) {
        let f = self.f;
        let end = f.t[i + 1].pair;
        let n = i + 2;
        match f.at(i) {
            "switch" if f.at(end + 1) == "{" => {
                let mut cases = HashMap::new();
                let mut j = end + 2;
                let mut body = None;
                while j < f.t[end + 1].pair {
                    if matches!(f.at(j), "case" | "default") {
                        if f.at(j) == "case" && f.at(j + 2) == ":" {
                            if let Some(first) = cases.insert(f.at(j + 1), f.t[j + 1].range()) {
                                self.pair(
                                    DupeCase,
                                    first,
                                    f.t[j + 1].range(),
                                    "Duplicate case label",
                                )
                            }
                        }
                        if let Some(from) = body {
                            if j > from
                                && !(from..j).any(|k| {
                                    matches!(f.at(k), "return" | "break" | "throw" | "continue")
                                })
                                && !f.src[f.t[j - 1].end..f.t[j].start].contains("fall")
                            {
                                self.one(Fallthrough, j)
                            }
                        }
                        body = Some(f.until(j, f.t[end + 1].pair, &[":"]) + 1);
                    }
                    j = f.after(j)
                }
            }
            "for" => {
                let cond = f.until(n, end, &[";"]) + 1;
                let step = f.until(cond, end, &[";"]) + 1;
                if cond < step - 1 && step <= end {
                    self.condition(cond, step - 1, true)
                }
                if step >= end {
                    return;
                }
                let (v, dir) = if matches!(f.at(step), "++" | "--") {
                    (f.at(step + 1), f.at(step))
                } else {
                    (f.at(step), f.at(step + 1))
                };
                if matches!(dir, "+=" | "-=")
                    && !f
                        .t
                        .get(step + 2 + usize::from(f.at(step + 2) == "-"))
                        .is_some_and(|tok| tok.kind == Kind::Number)
                {
                    return;
                }
                let sign = match dir {
                    "++" | "+=" => 1,
                    "--" | "-=" => -1,
                    _ => 0,
                } * if f.at(step + 2) == "-" { -1 } else { 1 };
                let comparison = match f.at(cond + 1) {
                    "<" | "<=" => 1,
                    ">" | ">=" => -1,
                    _ => 0,
                };
                if comparison != 0
                    && ((v == f.at(cond) && comparison == -sign)
                        || (v == f.at(cond + 2) && comparison == sign))
                {
                    self.pair(
                        Direction,
                        f.span(cond, step - 1),
                        f.span(step, end),
                        RULES[Direction as usize].3,
                    )
                }
            }
            "if" | "while" if n < end => {
                self.condition(n, end, f.at(i) == "while");
                if f.prev(i) == "else" && f.at(i.wrapping_sub(2)) == "}" {
                    let open = f.t[i - 2].pair;
                    if f.prev(open) == ")" {
                        let prev = f.t[open - 1].pair;
                        if f.prev(prev) == "if"
                            && f.src[f.span(prev, open)] == f.src[f.span(i + 1, end + 1)]
                        {
                            self.pair(
                                DupeElse,
                                f.span(prev + 1, open - 1),
                                f.span(n, end),
                                RULES[DupeElse as usize].3,
                            )
                        }
                    }
                }
            }
            _ => {}
        }
    }
    fn jump(&mut self, i: usize) {
        let f = self.f;
        if f.at(i) == "return" && f.at(i + 2) == "=" {
            self.one(ReturnAssign, i + 2)
        }
        if f.prev(i) == ")" || f.prev(i) == "else" {
            return;
        }
        let stop = f.until(i + 1, f.t.len(), &[";", "}"]);
        if f.at(stop) != ";" {
            return;
        }
        let mut next = stop + 1;
        // A direct jump out of a finally block also terminates its enclosing
        // try statement, regardless of how the try or catch block completed.
        let parent = f.t[i].parent as usize;
        if f.at(next) == "}" && f.at(parent) == "{" && f.prev(parent) == "finally" {
            next += 1;
        }
        while !matches!(
            f.at(next),
            "" | "}" | "case" | "default" | "catch" | "finally" | "else"
        ) {
            let at = f.at(next);
            if at == ";" {
                next += 1;
                continue;
            }
            if matches!(
                at,
                "function" | "class" | "async" | "try" | "do" | "switch" | "{" | "export"
            ) {
                break;
            }
            let last = f.until(next, f.t.len(), &[";", "}", "case", "default", "{"]);
            if f.at(last) == "{" {
                break;
            }
            let end = last + usize::from(f.at(last) == ";");
            if end <= next {
                break;
            }
            if at != "var" || f.until(next, end, &["="]) < end {
                self.warn(Unreachable, f.span(next, end))
            }
            if matches!(at, "return" | "throw" | "break" | "continue") {
                break;
            }
            // A conditional that always transfers control starts a new flow region.
            if at == "if"
                && f.at(next + 1) == "("
                && f.at(next + 2) == "true"
                && matches!(f.at(next + 3), ")" | "||")
                && matches!(
                    f.at(f.after(next + 1)),
                    "return" | "throw" | "break" | "continue"
                )
            {
                break;
            }
            next = end;
        }
    }
    fn jsx(&mut self) {
        let f = self.f;
        for i in 0..f.t.len() {
            if f.t[i].kind != Kind::Text || f.at(i) != "<" {
                continue;
            }
            let mut props = HashSet::new();
            let mut j = i + 2;
            while j < f.t.len() && f.at(j) != ">" {
                if f.t[j].kind == Kind::Tag && !props.insert(f.at(j)) {
                    self.one(DupAttr, j)
                }
                j = f.after(j)
            }
            if f.prev(i) == "=>" && !props.contains("key") && f.src[..f.t[i].start].ends_with("=> ")
            {
                self.one(ReactKey, i)
            }
        }
    }
}

fn canonical(name: &str) -> String {
    Rule::parse(name).map_or_else(|| name.to_owned(), |r| r.name().to_owned())
}
