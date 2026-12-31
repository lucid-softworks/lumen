use lumen_runtime::{Completion, Runtime};

#[test]
fn sync_results_survive_reuse_errors_and_nested_calls() {
    let mut rt = Runtime::new();
    let source = r#"
        const z = require("node:zlib");
        const first = z.deflateSync("first");
        const saved = z.inflateSync(first);
        let failed = false;
        try { z.inflateRawSync(Buffer.from([7])); } catch (_) { failed = true; }
        if (!failed) throw new Error("reserved block accepted");

        for (const [encode, decode, offset] of [
            ["deflateSync", "inflateSync", 4],
            ["gzipSync", "gunzipSync", 8],
            ["gzipSync", "gunzipSync", 4],
        ]) {
            const data = z[encode]("validate");
            data[data.length - offset] ^= 1;
            let rejected = false;
            try { z[decode](data); } catch (_) { rejected = true; }
            if (!rejected) throw new Error(decode + " accepted a corrupt trailer");
            data[data.length - offset] ^= 1;
            if (z[decode](data).toString() !== "validate") throw new Error("recovery failed");
        }

        // Conversion can run user code, including another compression call.
        let nested;
        const outer = z.deflateSync({
            length: 1,
            get 0() {
                nested = z.gzipSync("nested");
                return 65;
            }
        });
        if (z.inflateSync(outer).toString() !== "A" || z.gunzipSync(nested).toString() !== "nested")
            throw new Error("nested output corrupted");
        const view = new Uint8Array([0, 65, 66, 0]).subarray(1, 3);
        const result = z.inflateSync(z.deflateSync(view));
        if (!Buffer.isBuffer(result) || result.toString() !== "AB")
            throw new Error("incorrect Buffer or view bounds");
        view[0] = 67;
        if (z.inflateSync(z.deflateSync(view)).toString() !== "CB" || result.toString() !== "AB")
            throw new Error("stale input or aliased output");
        const large = "a".repeat(300000);
        if (z.inflateRawSync(z.deflateRawSync(large)).toString() !== large)
            throw new Error("large round trip failed");
        if (saved.toString() !== "first" || z.inflateSync(first).toString() !== "first")
            throw new Error("earlier result changed");
    "#;
    if let Completion::Throw { name, message } = rt.eval(source).unwrap() {
        panic!("{name}: {message}");
    }
}

#[test]
fn synchronous_gzip_chunks_support_tar_writers() {
    let mut rt = Runtime::new();
    let source = r#"
        const z = require("node:zlib");
        const assert = require("node:assert/strict");
        const {Z_NO_FLUSH, Z_FINISH} = z.constants;
        const gzip = z.createGzip();
        const input = Buffer.from("first");
        const concat = Buffer.concat;
        let archive;
        try {
            Buffer.concat = chunks => chunks;
            gzip._processChunk(input, Z_NO_FLUSH);
            input.fill(0);
            gzip._processChunk(Buffer.from(" second"), Z_NO_FLUSH);
            archive = gzip._processChunk(Buffer.alloc(0), Z_FINISH);
        } finally {
            Buffer.concat = concat;
        }
        assert.equal(z.gunzipSync(archive).toString(), "first second");
        assert.equal(gzip._handle, null);
        assert.throws(() => gzip._processChunk(input, Z_FINISH));
        const gunzip = z.createGunzip();
        gunzip._processChunk(archive.subarray(0, 4), Z_NO_FLUSH);
        assert.equal(gunzip._processChunk(archive.subarray(4), Z_FINISH).toString(), "first second");
        const empty = z.createGzip()._processChunk(Buffer.alloc(0), Z_FINISH);
        assert.equal(z.gunzipSync(empty).length, 0);
    "#;
    if let Completion::Throw { name, message } = rt.eval(source).unwrap() {
        panic!("{name}: {message}");
    }
}
