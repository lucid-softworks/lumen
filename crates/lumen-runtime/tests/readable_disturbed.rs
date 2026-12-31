use lumen_runtime::Runtime;

#[test]
fn readable_disturbed() {
    Runtime::new()
        .eval_module(
            r#"
            import stream from "node:stream";
            const { Readable, isDisturbed } = stream;
            const body = new Readable();
            body.push(Buffer.from("ok"));
            body.push(null);
            body.pause();
            body.read(0);
            if (isDisturbed(body) || body.readableDidRead) throw Error("unread body");
            if (body.read().toString() !== "ok" || !isDisturbed(body)) throw Error("read body");

            const flowing = new Readable();
            flowing.resume();
            if (isDisturbed(flowing)) throw Error("resume without data");
            flowing.push(Buffer.from("a"));
            if (!isDisturbed(flowing)) throw Error("flowing data");

            const objects = new Readable({ objectMode: true });
            objects.push(false);
            if (objects.read() !== false || !objects.readableDidRead) throw Error("object read");
            const aborted = new Readable();
            aborted.destroy();
            if (!isDisturbed(aborted)) throw Error("aborted body");
            "#,
            "readable_disturbed.mjs",
        )
        .unwrap();
}
