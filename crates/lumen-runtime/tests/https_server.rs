use lumen_runtime::Runtime;

#[test]
fn https_server() {
    Runtime::new().eval_module(r#"
        const https = require("node:https");
        const http = require("node:http");
        const util = require("node:util");
        const options = {key: Buffer.from("key"), cert: Buffer.from("cert")};
        function LegacyHttpsServer(opts) { https.Server.apply(this, [opts]); }
        util.inherits(LegacyHttpsServer, https.Server);
        for (const create of [
            () => https.createServer(options, () => {}),
            () => new https.Server(options),
            () => https.Server(options),
            () => https.Server.call({}, options),
            () => new LegacyHttpsServer(options),
            () => https.createServer(() => {})
        ]) {
            try { create(); throw Error("created a plaintext HTTPS server"); }
            catch (error) {
                if (error.code !== "ERR_HTTPS_SERVER_UNSUPPORTED" || !error.message.includes("TLS")) throw error;
            }
        }
        if (!(http.createServer() instanceof http.Server)) throw Error("HTTP server");
        if (typeof https.get !== "function" || https.request === http.request) throw Error("HTTPS client");
    "#, "https_server.mjs").unwrap();
}
