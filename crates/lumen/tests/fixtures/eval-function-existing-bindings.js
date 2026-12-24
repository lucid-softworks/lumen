function check(condition, description) {
    if (!condition) throw Error(description);
}

(function (x) {
    try {
        throw 3;
    } catch (x) {
        eval("function x() { return x; }");
        check(x === 3, "eval must not replace the catch parameter");
    }
    check(x === arguments[0], "eval function must update mapped parameter");
    check(x() === 3, "eval function must close over the catch value");
    check(!delete x, "formal parameter must remain non-deletable");
    check(x === arguments[0], "failed deletion must preserve the alias");
    x = 4;
    check(arguments[0] === 4, "alias must remain writable");
    arguments[0] = 5;
    check(x === 5, "alias must work in both directions");
})(1);

// The same existing-binding rule is required without a catch parameter.
(function () {
    var existingVar = 1;
    function existingFunction() { return 2; }
    eval("function existingVar() { return 3; } function existingFunction() { return 4; }");
    check(existingVar() === 3 && existingFunction() === 4, "functions must replace old values");
    check(!delete existingVar && !delete existingFunction, "ordinary var/function must remain non-deletable");
})();

// A binding introduced by eval is deletable, even if later replaced by a function.
(function () {
    eval("var createdVar = 1; function createdFunction() { return 2; }");
    eval("function createdVar() { return 3; } function createdFunction() { return 4; }");
    check(createdVar() === 3 && createdFunction() === 4, "existing eval bindings must be updated");
    check(delete createdVar && delete createdFunction, "eval-created bindings must remain deletable");
    check(typeof createdVar === "undefined" && typeof createdFunction === "undefined", "bindings were not deleted");
})();

// New function declarations in eval still create deletable bindings.
(function () {
    eval("function created() { return 1; }");
    check(created() === 1 && delete created, "new eval function binding must be deletable");
})();
