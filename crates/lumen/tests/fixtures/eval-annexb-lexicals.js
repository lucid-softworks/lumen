// Only the optional var-like promotion is skipped: the block still has a function.
let blocked = 1;
let inside;
eval("{ inside = blocked(); function blocked() { return 7; } }");
if (inside !== 7 || blocked !== 1 || Object.hasOwn(globalThis, "blocked")) {
    throw Error("global lexical binding was changed");
}

(function () {
    let local = 2;
    {
        const hidden = 3;
        // The with environment neither hides the intervening lexical nor prevents
        // promotion of an unrelated name in this same eval.
        with ({hidden: 4}) {
            eval("{ function local() {} function hidden() {} function free() { return 5; } }");
        }
        if (hidden !== 3) throw Error("inner lexical binding was changed");
    }
    if (local !== 2 || typeof hidden !== "undefined" || free() !== 5) {
        throw Error("incorrect function-scope promotion");
    }
})();

// An actual var or top-level function still conflicts, before any body side effect.
let ran = false;
for (const decl of ["var blocked;", "function blocked() {}"]) {
    let rejected = false;
    try { eval("ran = true; { function blocked() {} } " + decl); }
    catch (error) { rejected = error instanceof SyntaxError; }
    if (!rejected || ran) throw Error("explicit declaration must fail instantiation");
}
