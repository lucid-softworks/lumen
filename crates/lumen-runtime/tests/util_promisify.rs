use lumen_runtime::Runtime;

#[test]
fn promisified_functions_can_be_promisified_again() {
    Runtime::new()
        .eval_module(
            r#"
            import { promisify } from 'node:util';
            function ordinary(value, cb) { cb(null, value + 1); }
            function customized() { throw new Error('custom implementation was ignored'); }
            customized[promisify.custom] = async value => value + 2;

            for (const [callback, expected] of [[ordinary, 4], [customized, 5]]) {
                const once = promisify(callback);
                if (promisify(once) !== once) throw new Error('promisified function was wrapped again');
                const marker = Object.getOwnPropertyDescriptor(once, promisify.custom);
                if (!marker || marker.value !== once || marker.enumerable || marker.writable || !marker.configurable)
                    throw new Error('incorrect custom promisify marker');
                if (await promisify(once)(3) !== expected) throw new Error('incorrect result');
            }
            if (promisify(customized) !== customized[promisify.custom]) throw new Error('custom function was replaced');
            customized[promisify.custom] = {};
            let code;
            try { promisify(customized); } catch (error) { if (error instanceof TypeError) code = error.code; }
            if (code !== 'ERR_INVALID_ARG_TYPE') throw new Error('non-callable custom handler was accepted');
            "#,
            "util-promisify.mjs",
        )
        .unwrap();
}
