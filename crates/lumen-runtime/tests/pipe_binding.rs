use lumen_runtime::Runtime;

#[test]
fn pipe_binding() {
    Runtime::new()
        .eval_module(
            r#"
            const binding = process.binding("pipe_wrap");
            if (binding !== process.binding("pipe_wrap")) throw Error("unstable binding");
            const { SOCKET, SERVER, IPC, UV_READABLE, UV_WRITABLE } = binding.constants;
            if ([SOCKET, SERVER, IPC, UV_READABLE, UV_WRITABLE].join() !== "0,1,2,1,2") throw Error("constants");
            const handle = new binding.Pipe(IPC);
            handle.unref();
            if (handle.hasRef()) throw Error("unref");
            handle.ref();
            if (!handle.hasRef()) throw Error("ref");
            await new Promise(resolve => handle.close(resolve));
            if (handle.hasRef()) throw Error("closed");
            "#,
            "pipe_binding.mjs",
        )
        .unwrap();
}
