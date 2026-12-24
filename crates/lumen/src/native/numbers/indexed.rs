//! Speculate only across a bounded numeric loop with no observable operations.
//! The receiver table and field snapshots never outlive this invocation. A
//! miss discards scalar locals and enters the ordinary body at its start.
use super::*;
use std::collections::HashSet;

#[derive(Default)]
pub(super) struct Indexed {
    pub(super) source: Option<String>,
    pub(super) called: bool,
    pub(super) numeric: HashSet<String>,
    pub(super) params: usize,
    pub(super) iterations: u32,
}

/// Called only after the direct compiler has ruled out captures, dynamic
/// parameters, TDZ accesses and shadowing.
pub(crate) fn indexed_loop(f: &Function) -> Option<String> {
    let (Stmt::Return(Some(result)), body) = f.body.split_last()? else {
        return None;
    };
    let mut pass = Numbers {
        indexed: Some(Indexed {
            params: f.params.len(),
            ..Default::default()
        }),
        ..Default::default()
    };
    for p in &f.params {
        let Pattern::Ident(name) = &p.pattern else {
            return None;
        };
        pass.bind(name, false, 0)?;
    }
    let code = pass.list(body)?;
    let (ret, _) = pass.expr(result)?;
    let plan = pass.indexed?;
    let source = plan.source?;
    let calls = plan.iterations;
    if calls == 0 || !plan.called || plan.numeric.contains(&source) {
        return None;
    }
    let mut setup = String::new();
    let mut array = format!("let array=indexed_binding(env,{source:?})?;");
    for (i, p) in f.params.iter().enumerate() {
        let Pattern::Ident(name) = &p.pattern else {
            return None;
        };
        if name == &source {
            array = format!("let array=args.get({i})?.clone();");
        } else {
            writeln!(
                setup,
                "let V::Num(n{i})=*args.get({i})? else {{return None}};"
            )
            .ok()?;
        }
    }
    Some(format!(
        r#"
        if let Some(v)=(|| -> Option<f64> {{
            {array} {setup}
            let mut cache=[None;4];
            {code}
            Some({ret})
        }})() {{
            if batch_calls(c,{calls}) {{ return Ok(V::Num(v)); }}
        }}
    "#
    ))
}

impl Numbers {
    pub(super) fn receiver_index(&mut self, e: &Expr) -> Option<String> {
        let Expr::Index {
            obj,
            index,
            optional: false,
            ..
        } = e
        else {
            return None;
        };
        let Expr::Ident(name) = &**obj else {
            return None;
        };
        let plan = self.indexed.as_mut()?;
        if self
            .vars
            .get(name.as_str())
            .is_some_and(|slot| slot.id >= plan.params)
            // A second element read could be an unused getter with observable effects.
            || plan.source.is_some()
        {
            return None;
        }
        plan.source = Some(name.as_str().to_owned());
        self.expr(index).map(|x| x.0)
    }

    pub(super) fn indexed_call(&mut self, callee: &Expr, args: &[ArrayElem]) -> Option<String> {
        let Expr::Member {
            obj,
            prop,
            optional: false,
            ..
        } = callee
        else {
            return None;
        };
        let plan = self.indexed.as_mut()?;
        if plan.iterations == 0 || plan.called || prop.starts_with('#') || args.len() > 8 {
            return None;
        }
        // One call per iteration, so a cache entry is keyed solely by array index.
        plan.called = true;
        let index = match &**obj {
            Expr::Ident(name) => {
                let slot = self.vars.get(name.as_str())?;
                if !slot.receiver {
                    return None;
                }
                format!("n{}", slot.id)
            }
            other => self.receiver_index(other)?,
        };
        let mut inputs = String::new();
        for arg in args {
            let ArrayElem::Item(x) = arg else { return None };
            write!(inputs, "{},", self.expr(x)?.0).ok()?;
        }
        Some(format!(
            "indexed_call(c,&array,{index},{prop:?},&mut cache,&[{inputs}])?"
        ))
    }
}
