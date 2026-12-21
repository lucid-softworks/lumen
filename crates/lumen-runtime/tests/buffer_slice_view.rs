use lumen_runtime::{Completion, Runtime};

#[test]
fn buffer_slice_shares_storage() {
    let result = Runtime::new()
        .eval(
            r#"
            const original = Buffer.from([1, 2, 3]);
            const view = original.slice(-2, -1);
            if (!Buffer.isBuffer(view) || view.buffer !== original.buffer ||
                view.byteOffset !== original.byteOffset + 1 || view.length !== 1)
                throw Error("wrong Buffer view");
            view[0] = 9;
            if (original[1] !== 9) throw Error("slice write did not reach the buffer");
            original[1] = 8;
            if (view[0] !== 8) throw Error("buffer write did not reach the slice");
            "#,
        )
        .unwrap();
    if let Completion::Throw { name, message } = result {
        panic!("{name}: {message}");
    }
}
