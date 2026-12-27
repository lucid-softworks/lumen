//! WebAssembly: a from-scratch, std-only engine — binary decoder (`parse`), a bytecode interpreter
//! (`exec`), and the JS `WebAssembly.*` API assembled over native ops in `lib.rs`/`js/wasm.js`.
//! Supports the MVP instruction set plus common post-MVP ops (multi-value, sign-extension,
//! saturating conversions, bulk memory). Not supported: SIMD, threads/atomics, exceptions, GC.

pub mod exec;
pub mod parse;

pub use parse::{ExportKind, ImportKind, Module};

/// Describe a module's exports as `(name, kind)` for `WebAssembly.Module.exports()`.
pub fn export_descriptors(m: &Module) -> Vec<(String, &'static str)> {
    m.exports
        .iter()
        .map(|e| (e.name.clone(), kind_str(e.kind)))
        .collect()
}

/// Describe a module's imports as `(module, name, kind)` for `WebAssembly.Module.imports()`.
pub fn import_descriptors(m: &Module) -> Vec<(String, String, &'static str)> {
    m.imports
        .iter()
        .map(|i| {
            let kind = match i.kind {
                ImportKind::Func(_) => "function",
                ImportKind::Table(_) => "table",
                ImportKind::Memory(_) => "memory",
                ImportKind::Global(_) => "global",
            };
            (i.module.clone(), i.name.clone(), kind)
        })
        .collect()
}

fn kind_str(kind: ExportKind) -> &'static str {
    match kind {
        ExportKind::Func => "function",
        ExportKind::Table => "table",
        ExportKind::Memory => "memory",
        ExportKind::Global => "global",
    }
}

pub use parse::{decode, validate};

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use super::exec::{Host, Imports, Store, Val};
    use super::*;

    struct NoHost;
    impl Host for NoHost {
        fn call_host(
            &mut self,
            _store: &mut Store,
            _id: usize,
            _a: &[Val],
            _r: &[parse::ValType],
        ) -> Result<Vec<Val>, String> {
            Err("no imports".into())
        }
    }

    fn instance_of(bytes: &[u8]) -> (Store, usize) {
        let module = decode(bytes).expect("decode");
        let mut store = Store::default();
        let idx = store
            .instantiate(module, Imports::default())
            .expect("instantiate");
        (store, idx)
    }

    fn call(store: &mut Store, inst: usize, name: &str, args: Vec<Val>) -> Vec<Val> {
        let (_, addr) = store.export_addr(inst, name).expect("export");
        store.invoke(addr, args, &mut NoHost, 0).expect("invoke")
    }

    // (module (func (export "add") (param i32 i32) (result i32) local.get 0 local.get 1 i32.add))
    const ADD: &[u8] = &[
        0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00, // header
        0x01, 0x07, 0x01, 0x60, 0x02, 0x7f, 0x7f, 0x01, 0x7f, // type
        0x03, 0x02, 0x01, 0x00, // func
        0x07, 0x07, 0x01, 0x03, b'a', b'd', b'd', 0x00, 0x00, // export "add"
        0x0a, 0x09, 0x01, 0x07, 0x00, 0x20, 0x00, 0x20, 0x01, 0x6a, 0x0b, // code
    ];

    // (module (func (export "fac") (param i64) (result i64)
    //   (if (result i64) (i64.eqz (local.get 0))
    //     (then (i64.const 1))
    //     (else (i64.mul (local.get 0) (call 0 (i64.sub (local.get 0) (i64.const 1))))))))
    const FAC: &[u8] = &[
        0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00, //
        0x01, 0x06, 0x01, 0x60, 0x01, 0x7e, 0x01, 0x7e, // type: (i64)->i64
        0x03, 0x02, 0x01, 0x00, //
        0x07, 0x07, 0x01, 0x03, b'f', b'a', b'c', 0x00, 0x00, //
        0x0a, 0x17, 0x01, 0x15, 0x00, // code section, body size 0x15, 0 locals
        0x20, 0x00, 0x50, // local.get 0; i64.eqz
        0x04, 0x7e, // if (result i64)
        0x42, 0x01, // i64.const 1
        0x05, // else
        0x20, 0x00, // local.get 0
        0x20, 0x00, 0x42, 0x01, 0x7d, // local.get 0; i64.const 1; i64.sub
        0x10, 0x00, // call 0
        0x7e, // i64.mul
        0x0b, // end if
        0x0b, // end func
    ];

    #[test]
    fn runs_add() {
        let (mut store, inst) = instance_of(ADD);
        let r = call(&mut store, inst, "add", vec![Val::I32(2), Val::I32(3)]);
        assert_eq!(r[0].i32(), 5);
        let r = call(&mut store, inst, "add", vec![Val::I32(-10), Val::I32(4)]);
        assert_eq!(r[0].i32(), -6);
    }

    #[test]
    fn runs_recursion_and_control_flow() {
        let (mut store, inst) = instance_of(FAC);
        let r = call(&mut store, inst, "fac", vec![Val::I64(5)]);
        assert_eq!(r[0].i64(), 120);
        let r = call(&mut store, inst, "fac", vec![Val::I64(10)]);
        assert_eq!(r[0].i64(), 3628800);
    }

    #[test]
    fn branch_after_if_targets_the_enclosing_block_from_either_arm() {
        // (func (export "f") (param i32) (result i32)
        //   block
        //     local.get 0 if (result i32) i32.const 7 else i32.const 9 end
        //     local.set 0 br 0 unreachable
        //   end local.get 0)
        let bytes = [
            0, 97, 115, 109, 1, 0, 0, 0, 1, 6, 1, 0x60, 1, 0x7f, 1, 0x7f, // (i32) -> i32
            3, 2, 1, 0, 7, 5, 1, 1, b'f', 0, 0, 10, 24, 1, 22,
            0, // code, one function, no extra locals
            0x02, 0x40, 0x20, 0, 0x04, 0x7f, 0x41, 7, 0x05, 0x41, 9, 0x0b, 0x21, 0, 0x0c, 0, 0x00,
            0x0b, 0x20, 0, 0x0b,
        ];
        let (mut store, inst) = instance_of(&bytes);
        for (condition, expected) in [(1, 7), (0, 9)] {
            let result = call(&mut store, inst, "f", vec![Val::I32(condition)]);
            assert_eq!(result[0].i32(), expected);
        }
    }

    #[test]
    fn missing_branch_result_traps_instead_of_panicking() {
        let bytes = [
            0, 97, 115, 109, 1, 0, 0, 0, 1, 5, 1, 0x60, 0, 1, 0x7f, // () -> i32
            3, 2, 1, 0, 7, 5, 1, 1, b'f', 0, 0, 10, 9, 1, 7, 0, 0x02, 0x7f, 0x0c, 0, 0x0b,
            0x0b, // block (result i32) br 0 end end
        ];
        let (mut store, inst) = instance_of(&bytes);
        let (_, addr) = store.export_addr(inst, "f").unwrap();
        let error = store.invoke(addr, vec![], &mut NoHost, 0).unwrap_err();
        assert_eq!(error, "wasm: stack underflow on branch");
    }

    #[test]
    fn two_instances_share_one_store() {
        // The same module instantiated twice in one store yields independent instances with
        // distinct function addresses, both callable.
        let module = decode(ADD).expect("decode");
        let mut store = Store::default();
        let a = store
            .instantiate(Rc::clone(&module), Imports::default())
            .unwrap();
        let b = store.instantiate(module, Imports::default()).unwrap();
        assert_ne!(a, b);
        let (_, addr_a) = store.export_addr(a, "add").unwrap();
        let (_, addr_b) = store.export_addr(b, "add").unwrap();
        assert_ne!(addr_a, addr_b);
        assert_eq!(
            store
                .invoke(addr_a, vec![Val::I32(1), Val::I32(2)], &mut NoHost, 0)
                .unwrap()[0]
                .i32(),
            3
        );
        assert_eq!(
            store
                .invoke(addr_b, vec![Val::I32(40), Val::I32(2)], &mut NoHost, 0)
                .unwrap()[0]
                .i32(),
            42
        );
    }

    #[test]
    fn custom_sections_are_bounded_and_do_not_affect_section_order() {
        let (header, sections) = ADD.split_at(8);
        let custom: &[u8] = &[0, 3, 1, b'x', 0xff];
        let bytes = [header, custom, sections, custom, &[0, 1, 0]].concat();
        let module = decode(&bytes).unwrap();
        assert_eq!(module.exports[0].name, "add");

        for invalid in [
            &[0, 0][..],      // missing name
            &[0, 1, 1],       // name extends into the next section
            &[0, 2, 1, 0xff], // invalid UTF-8
        ] {
            assert!(!validate(&[header, invalid, sections].concat()));
        }
        assert!(!validate(&[header, &[0, 3, 1, b'x']].concat()));
    }

    #[test]
    fn data_count_belongs_between_elements_and_code() {
        let header = &ADD[..8];
        let elements: &[u8] = &[9, 1, 0];
        let count: &[u8] = &[12, 1, 0];
        let code: &[u8] = &[10, 1, 0];
        let data: &[u8] = &[11, 1, 0];
        let custom: &[u8] = &[0, 1, 0];
        assert!(validate(&[header, count, code].concat()));
        assert!(validate(
            &[header, elements, count, custom, code, data].concat()
        ));
        assert!(validate(&[header, count, data].concat()));
        for invalid in [
            &[count, elements][..],
            &[code, count],
            &[data, count],
            &[data, code],
            &[count, custom, count],
            &[count, code, code],
            &[count, data, data],
        ] {
            assert!(
                !validate(&[header, &invalid.concat()].concat()),
                "{invalid:?}"
            );
        }
    }

    #[test]
    fn data_count_matches_the_number_of_segments() {
        let header = &ADD[..8];
        let count: &[u8] = &[12, 1, 1];
        let passive: &[u8] = &[11, 4, 1, 1, 1, b'x'];
        let module = decode(&[header, count, passive].concat()).unwrap();
        assert_eq!(module.data[0].bytes, b"x");
        assert!(!validate(&[header, count].concat()));
        assert!(!validate(&[header, &[12, 1, 0], passive].concat()));
    }

    #[test]
    fn validate_accepts_and_rejects() {
        assert!(validate(ADD));
        assert!(!validate(b"not wasm"));
        assert!(!validate(&[0x00, 0x61, 0x73, 0x6d, 0x02, 0, 0, 0])); // bad version
    }
}
