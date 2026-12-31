use lumen_runtime::Runtime;

#[test]
fn buffer_big_uint64_le() {
    Runtime::new()
        .eval_module(
            r#"
            const buf = Buffer.alloc(12);
            const view = buf.slice(1, 11);
            if (view.writeBigUInt64LE !== view.writeBigUint64LE) throw Error("alias");
            if (view.writeBigUInt64LE(0x20010db800000000n, 1) !== 9 ||
                buf.toString("hex") !== "000000000000b80d01200000") throw Error("offset");
            if (view.writeBigUint64LE(0xffffffffffffffffn) !== 8 ||
                view.slice(0,8).toString("hex") !== "ffffffffffffffff") throw Error("max");
            const before = buf.toString("hex");
            for (const [value, offset, kind] of [[-1n,0,RangeError],[1n<<64n,0,RangeError],
              [0n,3,RangeError],[0n,-1,RangeError],[0n,0.5,RangeError],[0n,"0",TypeError],[1,0,TypeError]]) {
              try { view.writeBigUInt64LE(value, offset); throw Error("invalid write"); }
              catch (e) { if (!(e instanceof kind)) throw e; }
            }
            if (buf.toString("hex") !== before) throw Error("partial write");
            "#,
            "buffer_big_uint64_le.mjs",
        )
        .unwrap();
}
