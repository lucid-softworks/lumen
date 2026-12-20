//! Shared for-in key snapshots, including namespace checks and prototype ordering.
use crate::interpreter::{Abrupt, Interp};
use crate::value::{Exotic, Gc, Value};
use std::rc::Rc;

impl Interp {
    pub(crate) fn for_in_keys(&mut self, rhs: &Value) -> Result<Vec<Value>, Abrupt> {
        if let Value::Obj(o) = rhs {
            if let Some(keys) = self.own_for_in_keys(o) {
                return Ok(keys);
            }
        }
        // A module namespace's [[GetOwnProperty]] runs during enumeration, so an uninitialized export
        // makes the loop throw ReferenceError before any iteration.
        if let Value::Obj(o) = rhs {
            let ptr = std::rc::Rc::as_ptr(o) as usize;
            if self.is_namespace(ptr) {
                for k in self.enum_keys(rhs)? {
                    if let Some(res) = self.namespace_own_property(ptr, &k) {
                        res?;
                    }
                }
            }
        }
        Ok(self
            .enum_keys(rhs)?
            .into_iter()
            .map(Value::from_string)
            .collect())
    }

    // No duplicate set or string copies are needed when only the receiver
    // contributes keys. Recheck the prototype on each snapshot, including
    // descriptor changes that leave the layout unchanged.
    fn own_for_in_keys(&self, o: &Gc) -> Option<Vec<Value>> {
        let b = o.borrow();
        if !b.ic_plain.get() || !matches!(b.exotic, Exotic::None) {
            return None;
        }
        let keys = b.props.enumerable_named()?;
        if let Some(proto) = &b.proto {
            let p = proto.borrow();
            if p.proto.is_some()
                || !p.ic_plain.get()
                || !matches!(p.exotic, Exotic::None)
                || p.props.enumerable_named()?.next().is_some()
            {
                return None;
            }
        }
        Some(
            keys.map(|(slot, key, _)| Value::Str(b.props.enumeration_string(slot, key)))
                .collect(),
        )
    }

    fn enum_keys(&mut self, v: &Value) -> Result<Vec<String>, Abrupt> {
        let mut seen = std::collections::HashSet::new();
        let mut out = Vec::new();
        // A string primitive enumerates its index keys (ToObject makes them own properties).
        if let Value::Str(sv) = v {
            for k in 0..crate::jstr::unit_len(sv) {
                out.push(k.to_string());
            }
            return Ok(out);
        }
        let mut cur = match v {
            Value::Obj(o) => Some(o.clone()),
            _ => None,
        };
        while let Some(o) = cur {
            let ov = Value::Obj(o.clone());
            // A proxy level enumerates via its [[OwnPropertyKeys]] filtered by [[GetOwnProperty]]'s
            // enumerable flag, then walks its [[GetPrototypeOf]].
            if self.proxies.contains_key(&(Rc::as_ptr(&o) as usize)) {
                let keys =
                    crate::builtins::proxy_enum_string_keys(self, &ov).map_err(Abrupt::Throw)?;
                for k in keys {
                    if let Value::Str(ks) = k {
                        if seen.insert(ks.to_string()) {
                            out.push(ks.to_string());
                        }
                    }
                }
                let parent =
                    crate::builtins::js_get_prototype_of(self, &ov).map_err(Abrupt::Throw)?;
                cur = match parent {
                    Value::Obj(p) => Some(p),
                    _ => None,
                };
                continue;
            }
            // for-in visits own enumerable string keys in spec order, then up the prototype chain.
            // TypedArray elements enumerate first (they live outside the property map).
            if let Some(info) = self.typed_arrays.get(&(Rc::as_ptr(&o) as usize)).copied() {
                for idx in 0..self.ta_len(&info).unwrap_or(0) {
                    let k = idx.to_string();
                    if seen.insert(k.clone()) {
                        out.push(k);
                    }
                }
            }
            let (level, parent) = {
                let b = o.borrow();
                let level: Vec<(String, bool)> = b
                    .props
                    .ordered_keys()
                    .into_iter()
                    .filter(|k| !Interp::is_sym_key(k) && !Interp::is_private_key(k))
                    .map(|k| {
                        let e = b.props.get(&k).map(|p| p.enumerable()).unwrap_or(false);
                        (k.to_string(), e)
                    })
                    .collect();
                (level, b.proto.clone())
            };
            for (k, enumerable) in level {
                // A non-enumerable own property still *shadows* an enumerable prototype one.
                if seen.insert(k.clone()) && enumerable {
                    out.push(k);
                }
            }
            cur = parent;
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use crate::{bytecode::Tier, Completion, Engine};

    fn check(source: &str) {
        for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
            let mut engine = Engine::new();
            engine.set_tier(tier);
            engine.set_tier_threshold(0);
            let script =
                format!("function eq(a,b){{if(a!==b)throw new Error(a+' != '+b)}} {source}; 'ok'");
            match engine.eval(&script, false).unwrap() {
                Completion::Value(v) => assert_eq!(v, "ok", "{tier:?}"),
                Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
            }
        }
    }

    #[test]
    fn named_enumeration_rechecks_order_descriptors_and_prototypes() {
        check(
            r#"
            function keys(o) { let out = []; for (const k in o) out.push(k); return out.join(); }
            const proto = Object.create(null), o = Object.create(proto);
            o.z = 1; o.a = 2; o['01'] = 3; o[Symbol()] = 4;
            Object.defineProperty(o, 'hidden', {value:5, configurable:true});
            for (let i=0; i<50; i++) {
                eq(keys(o), 'z,a,01');
                eq(Object.keys(o).join(), 'z,a,01');
                eq(Object.values(o).join(), '1,2,3');
                eq(Object.entries(o).join(), 'z,1,a,2,01,3');
            }
            proto.hidden = 6; proto.extra = 7;
            eq(keys(o), 'z,a,01,extra');
            Object.defineProperty(proto,'extra',{enumerable:false});
            Object.defineProperty(o,'a',{enumerable:false});
            eq(keys(o), 'z,01');
            eq(Object.values(o).join(), '1,3');
            delete o.z; o.z = 8;
            eq(Object.keys(o).join(), '01,z');
            o[4294967295]=9; o[4294967294]=10; o[2]=11;
            eq(keys(o), '2,4294967294,01,z,4294967295');
            eq(Object.values(o).join(), '11,10,3,8,9');
            Object.setPrototypeOf(o, {inherited:1});
            eq(keys(o), '2,4294967294,01,z,4294967295,inherited');
        "#,
        );
    }

    #[test]
    fn indexed_names_remain_live_across_enumeration_and_reentry() {
        check(
            r#"
            const proto = Object.create(null), o = Object.create(proto);
            for (let n=0; n<64; n++) o['p'+n] = n;
            const saved = Object.keys(o);
            function scan() {
                let sum = 0;
                for (const k in o) sum += o[k];
                return sum;
            }
            for (let n=0; n<20; n++) eq(scan(), 2016);
            let calls = 0;
            for (const k in o) {
                if (k === 'p1') {
                    delete o.p1;
                    proto.p1 = 101;
                    eq(o[k], 101);
                }
                if (k === 'p2') {
                    Object.defineProperty(o, k, {get(){
                        calls++;
                        for (const inner in o) if (inner === 'p5') break;
                        $262.gc();
                        return this.p5;
                    }});
                    eq(o[k], 5);
                }
            }
            eq(calls, 1);
            delete proto.p1;
            o.p1 = 81;
            Object.defineProperty(o, 'p2', {enumerable:false});
            o[Symbol()] = 88;
            const keys = Object.keys(o);
            eq(keys.length, 63); eq(keys[1], 'p3'); eq(keys[62], 'p1');
            eq(Object.entries(o)[62].join(), 'p1,81'); eq(calls, 1);
            Object.defineProperty(o, 'p2', {enumerable:true});
            eq(Object.entries(o)[1].join(), 'p2,5'); eq(calls, 2);
            eq(saved[1], 'p1'); eq(saved[63], 'p63');
        "#,
        );
    }

    #[test]
    fn enumerable_getters_proxies_and_entry_owners() {
        check(
            r#"
            for (const method of [Object.values, Object.entries]) {
                let calls = 0;
                const o = {a:1,b:2,c:3};
                Object.defineProperty(o,'c',{enumerable:false});
                Object.defineProperty(o,'a',{get(){
                    calls++; delete o.b; o.d = 4;
                    Object.defineProperty(o,'c',{enumerable:true});
                    $262.gc(); return 5;
                }});
                eq(Object.keys(o).join(),'a,b'); eq(calls,0);
                eq(method(o).join(),method===Object.values?'5,3':'a,5,c,3');
                eq(calls,1);
            }
            let log = '';
            const p = new Proxy({x:1,y:2},{
                ownKeys(){ log+='K'; return ['y','x']; },
                getOwnPropertyDescriptor(t,k){log+='D'+k; return Object.getOwnPropertyDescriptor(t,k);},
                get(t,k){log+='G'+k; return t[k];}
            });
            eq(Object.entries(p).join(),'y,2,x,1'); eq(log,'KDyGyDxGx');
            let o = {};
            for (let i=0;i<100;i++) o['k'+i]={i};
            const a = Object.entries(o), b = Object.entries(o);
            a[0][0]='other'; eq(b[0][0],'k0');
            eq(a[0][1],b[0][1]); o=null; $262.gc();
            eq(a[99][1].i,99); eq(Object.getPrototypeOf(a[0]),Array.prototype);
        "#,
        );
    }
}
