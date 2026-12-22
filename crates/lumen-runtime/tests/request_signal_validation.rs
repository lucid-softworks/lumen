use lumen_runtime::{Completion, Runtime};

#[test]
fn request_rejects_non_abort_signal() {
    let source = r#"
        // Plain objects and primitives must be rejected with TypeError.
        for (const bad of [{}, { aborted: false }, 'abort', 123, true, () => {}]) {
            let threw = false;
            try {
                new Request('http://localhost/', { signal: bad });
            } catch (e) {
                threw = e instanceof TypeError;
            }
            if (!threw) {
                throw Error(`expected TypeError for signal=${JSON.stringify(bad)}`);
            }
        }

        // Valid values: omitted, undefined, null, or AbortSignal.
        if (new Request('http://localhost/').signal !== null) {
            throw Error('expected null signal by default');
        }
        if (new Request('http://localhost/', { signal: undefined }).signal !== null) {
            throw Error('expected null signal for undefined');
        }
        if (new Request('http://localhost/', { signal: null }).signal !== null) {
            throw Error('expected null signal for null');
        }
        const ac = new AbortController();
        const req = new Request('http://localhost/', { signal: ac.signal });
        if (req.signal !== ac.signal) {
            throw Error('expected Request to accept AbortSignal');
        }
        // Explicitly passing signal: null overrides an inherited signal.
        if (new Request(req, { signal: null }).signal !== null) {
            throw Error('expected signal: null to clear inherited signal');
        }
    "#;
    if let Completion::Throw { name, message } = Runtime::new().eval(source).unwrap() {
        panic!("{name}: {message}");
    }
}
