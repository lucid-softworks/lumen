use lumen_runtime::Runtime;

#[test]
fn partial_zero_minor_caret_allows_patch_releases() {
    Runtime::new()
        .eval_module(
            r#"
            const cases = [
                ["0.0.0", "^0.0", true],
                ["0.0.9", "^0.0", true],
                ["0.0.9", "^0.0.x", true],
                ["0.0.9", "^0.0.*", true],
                ["0.0.9+build.1", "^0.0", true],
                ["0.1.0", "^0.0", false],
                ["0.0.9-beta.1", "^0.0", false],
                ["0.0.0", "^0.0.0", true],
                ["0.0.1", "^0.0.0", false],
                ["0.1.9", "^0.1", true],
                ["0.2.0", "^0.1", false],
            ];
            for (const [version, range, expected] of cases) {
                if (Bun.semver.satisfies(version, range) !== expected) {
                    throw Error(version + " in " + range + ": expected " + expected);
                }
            }
            "#,
            "bun-semver-caret.mjs",
        )
        .unwrap();
}
