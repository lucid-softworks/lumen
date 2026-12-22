use lumen_runtime::{Completion, Runtime};

#[test]
fn path_posix_parse_matches_node_for_root_and_dot_edges() {
    let source = r#"
        const { posix } = require('node:path');
        const assertParse = (input, expected) => {
            const actual = JSON.stringify(posix.parse(input));
            const exp = JSON.stringify(expected);
            if (actual !== exp) {
                throw Error(`posix.parse(${JSON.stringify(input)}): expected ${exp}, got ${actual}`);
            }
        };

        assertParse('//a', { root: '/', dir: '/', base: 'a', ext: '', name: 'a' });
        assertParse('//', { root: '/', dir: '/', base: '', ext: '', name: '' });
        assertParse('///a', { root: '/', dir: '//', base: 'a', ext: '', name: 'a' });
        assertParse('/..', { root: '/', dir: '/', base: '..', ext: '.', name: '.' });
        assertParse('/.', { root: '/', dir: '/', base: '.', ext: '', name: '.' });
        assertParse('/', { root: '/', dir: '/', base: '', ext: '', name: '' });
        assertParse('..', { root: '', dir: '', base: '..', ext: '', name: '..' });
        assertParse('.', { root: '', dir: '', base: '.', ext: '', name: '.' });
        assertParse('/a/b.txt', { root: '/', dir: '/a', base: 'b.txt', ext: '.txt', name: 'b' });
        assertParse('a/b', { root: '', dir: 'a', base: 'b', ext: '', name: 'b' });
        assertParse('.hidden', { root: '', dir: '', base: '.hidden', ext: '', name: '.hidden' });
        assertParse('.hidden.txt', { root: '', dir: '', base: '.hidden.txt', ext: '.txt', name: '.hidden' });
        assertParse('', { root: '', dir: '', base: '', ext: '', name: '' });
    "#;
    if let Completion::Throw { name, message } = Runtime::new().eval(source).unwrap() {
        panic!("{name}: {message}");
    }
}
