use lumen::{Completion, Engine};

#[test]
fn escaped_auto_accessor_keyword_is_a_parse_error() {
    for source in [
        r"class C { acc\u0065ssor value; }",
        r"class C { static acc\u0065ssor value; }",
        r"(class { acc\u0065ssor value; });",
        r"(class { static acc\u0065ssor value; });",
    ] {
        assert!(Engine::new().eval(source, false).is_err(), "{source}");
    }
}

#[test]
fn escaped_accessor_property_names_remain_valid() {
    let source = r"
        class C { acc\u0065ssor = 1; static acc\u0065ssor() { return 2; } }
        class D { accessor value = 3; }
        [new C().accessor, C.accessor(), new D().value].join(',')
    ";
    match Engine::new().eval(source, false).unwrap() {
        Completion::Value(v) => assert_eq!(v, "1,2,3"),
        Completion::Throw { name, message } => panic!("{name}: {message}"),
    }
}
