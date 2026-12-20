use lumen_runtime::{Completion, Runtime};

#[test]
fn buffer_search_counts_newlines_with_view_relative_indices() {
    let source = r#"
        const chunk = Buffer.from([10, 65, 10, 10, 66, 10, 67, 10]).subarray(1, 7);
        const matches = [];
        for (let i = chunk.indexOf(10); i !== -1; i = chunk.indexOf(10, i + 1))
            matches.push(i);
        if (matches.join() !== '1,2,4' || chunk.lastIndexOf(10, -3) !== 2 ||
            chunk.includes(10, 5)) throw Error('wrong Buffer search result');
    "#;
    if let Completion::Throw { name, message } = Runtime::new().eval(source).unwrap() {
        panic!("{name}: {message}");
    }
}
