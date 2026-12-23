use lumen_runtime::{Runtime, Value};

#[test]
fn node_url_file_url_round_trip_preserves_utf8_spaces_and_literal_percent() {
    let mut runtime = Runtime::new();
    let mut module = runtime
        .eval_module(
            r#"
            import { pathToFileURL, fileURLToPath } from "node:url";

            const utf8Space = "/tmp/café file";
            const utf8Url = pathToFileURL(utf8Space);
            const utf8Back = fileURLToPath(utf8Url);
            const utf8BackStr = fileURLToPath(utf8Url.href);

            const literalPct = "/tmp/literal%20file";
            const pctUrl = pathToFileURL(literalPct);
            const pctBack = fileURLToPath(pctUrl);
            const pctBackStr = fileURLToPath(pctUrl.href);

            const hashPath = "/tmp/project#1/mod.mjs";
            const hashUrl = pathToFileURL(hashPath);
            const hashBack = fileURLToPath(hashUrl);

            const tabPath = "/tmp/a\tb";
            const tabUrl = pathToFileURL(tabPath);
            const tabBack = fileURLToPath(tabUrl);

            const trailingSpacePath = "/tmp/a ";
            const trailingSpaceUrl = pathToFileURL(trailingSpacePath);
            const trailingSpaceBack = fileURLToPath(trailingSpaceUrl);

            const encodedSlashCodes = [];
            for (const bad of ["file:///tmp/a%2Fb", "file:///tmp/a%2fb"]) {
              try {
                fileURLToPath(bad);
                encodedSlashCodes.push("no-error");
              } catch (e) {
                encodedSlashCodes.push(e.code || e.name);
              }
            }
            const doubleEncodedSlash = fileURLToPath("file:///tmp/a%252Fb");

            export default JSON.stringify({
              utf8Href: utf8Url.href,
              utf8Back,
              utf8BackStr,
              pctHref: pctUrl.href,
              pctBack,
              pctBackStr,
              hashHref: hashUrl.href,
              hashBack,
              tabEndsWith: tabUrl.href.endsWith("a%09b"),
              tabBack,
              trailingSpaceEndsWith: trailingSpaceUrl.href.endsWith("a%20"),
              trailingSpaceBack,
              encodedSlashCodes,
              doubleEncodedSlash,
            });
            "#,
            "url-file-roundtrip.mjs",
        )
        .unwrap();
    let Value::Str(res) = module.get("default").unwrap() else {
        panic!("expected string result");
    };
    assert_eq!(
        &*res,
        r#"{"utf8Href":"file:///tmp/caf%C3%A9%20file","utf8Back":"/tmp/café file","utf8BackStr":"/tmp/café file","pctHref":"file:///tmp/literal%2520file","pctBack":"/tmp/literal%20file","pctBackStr":"/tmp/literal%20file","hashHref":"file:///tmp/project%231/mod.mjs","hashBack":"/tmp/project#1/mod.mjs","tabEndsWith":true,"tabBack":"/tmp/a\tb","trailingSpaceEndsWith":true,"trailingSpaceBack":"/tmp/a ","encodedSlashCodes":["ERR_INVALID_FILE_URL_PATH","ERR_INVALID_FILE_URL_PATH"],"doubleEncodedSlash":"/tmp/a%2Fb"}"#
    );
}
