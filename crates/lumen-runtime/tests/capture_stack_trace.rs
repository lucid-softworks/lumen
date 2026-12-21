use lumen_runtime::{Completion, Runtime};

fn check(source: &str) {
    if let Completion::Throw { name, message } = Runtime::new().eval(source).unwrap() {
        panic!("{name}: {message}");
    }
}

#[test]
fn explicit_capture_snapshots_callers_before_formatting() {
    check(
        r#"
        function capture() {
            const target = {};
            Error.captureStackTrace(target, capture);
            return target;
        }
        function caller() { return capture(); }
        function outer() { return caller(); }
        Error.stackTraceLimit = 2;
        const formatted = outer();
        const structured = outer();
        Error.stackTraceLimit = 0;
        const lines = formatted.stack.split('\n');
        if (lines.length !== 3 || !lines[1].startsWith('    at caller') ||
            !lines[2].startsWith('    at outer')) throw Error(formatted.stack);
        Error.prepareStackTrace = (_, sites) => sites.map(s => s.getFunctionName()).join();
        if (structured.stack !== 'caller,outer' || outer().stack !== '')
            throw Error('wrong captured callers or limit');
        "#,
    );
}

#[test]
fn cutoff_matches_identity_before_applying_limit() {
    check(
        r#"
        Error.stackTraceLimit = 1;
        Error.prepareStackTrace = (_, sites) => sites.map(s => s.getFunctionName()).join();
        const inner = function same(cutoff) {
            const target = {};
            Error.captureStackTrace(target, cutoff);
            return target.stack;
        };
        const outer = function same(cutoff) { return inner(cutoff); };
        function caller(cutoff) { return outer(cutoff); }
        if (caller(outer) !== 'caller' || caller(inner) !== 'same' ||
            caller(function same() {}) !== '') throw Error('wrong identity cutoff');
        "#,
    );
}

#[test]
fn omitted_or_non_function_cutoff_keeps_the_direct_caller() {
    check(
        r#"
        Error.prepareStackTrace = (_, sites) => sites[0].getFunctionName();
        function helper() {
            const a = {}, b = {};
            Error.captureStackTrace(a);
            Error.captureStackTrace(b, 42);
            if (a.stack !== 'helper' || b.stack !== 'helper') throw Error('missing helper');
        }
        helper();
        "#,
    );
}

#[test]
fn recursive_cutoff_uses_the_innermost_match_and_numeric_limit() {
    check(
        r#"
        Error.prepareStackTrace = (_, sites) => sites.map(s => s.getFunctionName()).join();
        function recurse(n) {
            if (n) return recurse(n - 1);
            const target = {};
            Error.captureStackTrace(target, recurse);
            return target.stack;
        }
        Error.stackTraceLimit = 1.5;
        if (recurse(2) !== 'recurse') throw Error('wrong recursive cutoff');
        Error.stackTraceLimit = -1;
        if (recurse(2) !== '') throw Error('negative limit');
        Error.stackTraceLimit = '1';
        if (recurse(2) !== undefined) throw Error('non-numeric limit');
        "#,
    );
}
