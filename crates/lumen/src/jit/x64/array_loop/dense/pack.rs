//! Basic-block SLP. A group of independent double assignments can share a
//! YMM home if every definition is vectorizable. Scalar uses extract a
//! lane. Floating operations stay in tree order, with no reassociation.
use super::*;

pub(super) enum Vector {
    Home,
    Broadcast(Id),
    Load(Id, Id),
    Binary(u8, Box<Vector>, Box<Vector>),
}
pub(super) struct Pack {
    pub(super) ids: [Id; 4],
    pub(super) groups: Vec<(usize, Vector)>,
}

fn vector(g: &Graph, ids: [Id; 4], xs: [Id; 4], depth: usize) -> Option<Vector> {
    let nodes = xs.map(|id| g.expressions[id]);
    if nodes == ids.map(Expr::Input) {
        return Some(Vector::Home);
    }
    if xs.iter().all(|&x| x == xs[0]) {
        return Some(Vector::Broadcast(xs[0]));
    }
    match nodes[0] {
        Expr::Read(base, _) => {
            let mut first = None;
            for (lane, node) in nodes.into_iter().enumerate() {
                let Expr::Read(b, x) = node else { return None };
                if b != base {
                    return None;
                }
                let (index, k) = match g.expressions[x] {
                    Expr::Binary(0x58, i, k) if code::literal(g.expressions[k]).is_some() => {
                        (i, code::literal(g.expressions[k])?)
                    }
                    _ => (x, 0),
                };
                if k != lane as i32 || *first.get_or_insert(index) != index {
                    return None;
                }
            }
            Some(Vector::Load(base, first?))
        }
        Expr::Binary(op, ..) if depth < 2 => {
            let mut left = [0; 4];
            let mut right = [0; 4];
            for (i, node) in nodes.into_iter().enumerate() {
                let Expr::Binary(other, l, r) = node else {
                    return None;
                };
                if op != other {
                    return None;
                }
                left[i] = l;
                right[i] = r;
            }
            Some(Vector::Binary(
                op,
                Box::new(vector(g, ids, left, depth + 1)?),
                Box::new(vector(g, ids, right, depth + 1)?),
            ))
        }
        _ => None,
    }
}
impl Pack {
    pub(super) fn find(g: &Graph) -> Option<Self> {
        if !std::is_x86_feature_detected!("avx2") {
            return None;
        }
        for window in g.statements.windows(4) {
            let mut ids = [0; 4];
            if !window.iter().enumerate().all(|(lane, st)| {
                let Action::Assign(id, _) = st.action else {
                    return false;
                };
                if g.plan.0[id].kind != Kind::Float
                    || g.plan.0[id].required
                    || ids[..lane].contains(&id)
                {
                    return false;
                }
                ids[lane] = id;
                true
            }) {
                continue;
            }
            if let Some(pack) = Self::build(g, ids) {
                return Some(pack);
            }
        }
        None
    }
    fn build(g: &Graph, ids: [Id; 4]) -> Option<Self> {
        let mut groups = vec![];
        let mut n = 0;
        let mut useful = false;
        while n < g.statements.len() {
            if !matches!(g.statements[n].action,Action::Assign(id,_) if ids.contains(&id)) {
                n += 1;
                continue;
            }
            let mut written = 0;
            let mut xs = [0; 4];
            for (lane, st) in g.statements.get(n..n + 4)?.iter().enumerate() {
                let Action::Assign(id, x) = st.action else {
                    return None;
                };
                if ids[lane] != id || st.reads & written != 0 {
                    return None;
                }
                if lane > 0
                    && g.statements.iter().any(
                        |s| matches!(s.action,Action::Jump(t)|Action::Branch(_,_,_,t) if t==st.pc),
                    )
                {
                    return None;
                }
                xs[lane] = x;
                written |= 1u64 << id;
            }
            let tree = vector(g, ids, xs, 0)?;
            useful |= matches!(tree, Vector::Load(..) | Vector::Binary(..));
            groups.push((n, tree));
            n += 4;
        }
        useful.then_some(Self { ids, groups })
    }
}
