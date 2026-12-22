use lumen_runtime::{Completion, Runtime};

#[test]
fn request_rejects_non_abort_signal() {
    let source = r#"
        // Plain objects, primitives, and uninitialized AbortSignal prototypes must be rejected with TypeError.
        for (const bad of [{}, { aborted: false }, 'abort', 123, true, () => {}, Object.create(AbortSignal.prototype)]) {
            let threw = false;
            try {
                new Request('http://localhost/', { signal: bad });
            } catch (e) {
                threw = e instanceof TypeError;
            }
            if (!threw) {
                throw Error(`expected TypeError for signal=${String(bad)}`);
            }
        }

        // Valid values: omitted, undefined, null, or initialized AbortSignal.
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
        for (const factorySignal of [AbortSignal.abort(), AbortSignal.timeout(10), AbortSignal.any([ac.signal])]) {
            if (new Request('http://localhost/', { signal: factorySignal }).signal !== factorySignal) {
                throw Error('expected Request to accept factory AbortSignal');
            }
        }
        // Uninitialized AbortSignal prototype must also be rejected when cloning a Request.
        let cloneThrew = false;
        try {
            new Request(req, { signal: Object.create(AbortSignal.prototype) });
        } catch (e) {
            cloneThrew = e instanceof TypeError;
        }
        if (!cloneThrew) {
            throw Error('expected TypeError for Object.create(AbortSignal.prototype) on Request input');
        }
        // Explicitly passing signal: null overrides an inherited signal.
        if (new Request(req, { signal: null }).signal !== null) {
            throw Error('expected signal: null to clear inherited signal');
        }

        // init.signal must be read exactly once for both URL and Request inputs.
        let urlReads = 0;
        const urlReq = new Request('http://localhost/', {
            get signal() { return ++urlReads === 1 ? undefined : {}; }
        });
        if (urlReads !== 1 || urlReq.signal !== null) {
            throw Error(`expected single signal read for URL input (reads=${urlReads})`);
        }
        let cloneReads = 0;
        const clonedReq = new Request(req, {
            get signal() { return ++cloneReads === 1 ? undefined : {}; }
        });
        if (cloneReads !== 1 || clonedReq.signal !== ac.signal) {
            throw Error(`expected single signal read for Request input (reads=${cloneReads})`);
        }
    "#;
    if let Completion::Throw { name, message } = Runtime::new().eval(source).unwrap() {
        panic!("{name}: {message}");
    }
}
