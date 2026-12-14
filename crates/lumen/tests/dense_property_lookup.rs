//! Descriptor-based array writes share the dense entry map with indexed operations.
use lumen::{bytecode::Tier, Completion, Engine};

#[test]
fn indexed_descriptors_remain_correct_across_holes_sparse_keys_and_slot_shifts() {
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(0);
        let result = engine
            .eval(
                r#"
            function assert(v) { if (!v) throw new Error('descriptor mismatch'); }
            function exercise(a) {
                for (let i=0;i<512;i++) Object.defineProperty(a,String(i),{
                    value:i,writable:true,enumerable:true,configurable:true
                });
                a[1000000]=9;
                a['01']=11;
                a.label=12;
                delete a[0]; delete a[250];
                Object.defineProperty(a,'251',{get(){return 42},configurable:true});
                Object.defineProperty(a,'250',{value:7,writable:false,configurable:true});
                assert(!Object.hasOwn(a,'0') && a[250]===7 && a[251]===42);
                assert(a[249]===249 && a[252]===252 && a[1000000]===9);
                assert(a['01']===11 && a.label===12);
                assert(Object.getOwnPropertyDescriptor(a,'250').writable===false);
                if (Array.isArray(a)) {
                    a.length=256;
                    assert(!Object.hasOwn(a,'256') && !Object.hasOwn(a,'1000000'));
                    a[0]=99;
                    assert(a[0]===99 && a[255]===255 && a.label===12);
                }
            }
            exercise([]); exercise({}); exercise([1,2,3]);
            'passed'
        "#,
                false,
            )
            .unwrap();
        match result {
            Completion::Value(v) => assert_eq!(v, "passed", "{tier:?}"),
            Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
        }
    }
}

#[test]
fn object_stacks_keep_identity_across_spills_holes_and_reflection() {
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(0);
        let result = engine
            .eval(
                r#"
            function exercise(n) {
                const a=[], obj={n};
                for(let i=0;i<n;i++) a.push(obj);
                if(a.length!==n || Object.keys(a).length!==n) throw 'keys';
                $262.gc();
                for(let i=0;i<n;i++) if(a.pop()!==obj) throw 'owner';
                a.push('s',obj); a.extra=1; delete a[0];
                if(0 in a || a[1]!==obj || Object.keys(a).join()!=='1,extra') throw 'hole';
                a[100000]=obj;
                if(a.length!==100001 || a[100000]!==obj || a[1]!==obj) throw 'sparse';
                a.length=2;
                Object.defineProperty(a,1,{get(){return 77},configurable:true});
                if(a.pop()!==77 || a.length!==1) throw 'descriptor';
            }
            for(let n of [1,2,9,10,11,32,64]) exercise(n);
            function literal(){return ['a','b']}
            const first=literal(); first.pop(); first.push('x');
            if(literal().join()!=='a,b') throw 'shared literal';
            'passed'
        "#,
                false,
            )
            .unwrap();
        assert!(
            matches!(result, Completion::Value(v) if v=="passed"),
            "{tier:?}"
        );
    }
}
