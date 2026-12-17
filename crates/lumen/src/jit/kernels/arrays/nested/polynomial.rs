//! Algebraic simplification for bounded integer streams. Represent sums
//! of products as sparse polynomials, interning floor divisions as opaque
//! variables. Extract divisible terms before interning. This lets a shift
//! cancel a mask even when additions and multiplications intervene.
//!
//! A range proof covers the ORIGINAL operations. The replacement computes
//! only observable results, using modular 64-bit arithmetic, and leaves
//! the last iteration to the normal emitter to materialize scratch locals.
use super::super::{Inst, Plan as AffinePlan};
use super::*;
#[cfg(lumen_x64)]
#[path = "polynomial/vector.rs"]
mod vector;
use std::collections::BTreeMap;

#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
struct Poly(BTreeMap<Vec<usize>, i64>);
impl Poly {
    fn term(&mut self, key: Vec<usize>, v: i64) -> Option<()> {
        if key.len() > 4 || self.0.len() > 32 {
            return None;
        }
        let sum = self.0.get(&key).copied().unwrap_or(0).checked_add(v)?;
        if sum == 0 {
            self.0.remove(&key);
        } else {
            self.0.insert(key, sum);
        }
        Some(())
    }
    fn atom(i: usize) -> Self {
        Self(BTreeMap::from([(vec![i], 1)]))
    }
    fn add(mut self, rhs: &Self, scale: i64) -> Option<Self> {
        for (key, v) in &rhs.0 {
            self.term(key.clone(), v.checked_mul(scale)?)?
        }
        Some(self)
    }
    fn mul(&self, rhs: &Self) -> Option<Self> {
        let mut out = Self::default();
        for (a, x) in &self.0 {
            for (b, y) in &rhs.0 {
                let mut key = a.clone();
                key.extend_from_slice(b);
                key.sort_unstable();
                out.term(key, x.checked_mul(*y)?)?
            }
        }
        Some(out)
    }
    fn quotient(&self, bits: u8, atoms: &mut Vec<Atom>) -> Option<Self> {
        let divisor = 1i64 << bits;
        let mut whole = Self::default();
        let mut rest = Self::default();
        for (key, &n) in &self.0 {
            whole.term(key.clone(), n.div_euclid(divisor))?;
            rest.term(key.clone(), n.rem_euclid(divisor))?;
        }
        if !rest.0.is_empty() {
            let id = intern(atoms, Atom::Floor(rest, bits));
            whole.term(vec![id], 1)?;
        }
        Some(whole)
    }
}
#[derive(Clone, PartialEq)]
enum Atom {
    Local(usize),
    Element(usize),
    Floor(Poly, u8),
}
fn intern(all: &mut Vec<Atom>, x: Atom) -> usize {
    all.iter().position(|v| *v == x).unwrap_or_else(|| {
        all.push(x);
        all.len() - 1
    })
}
#[derive(Clone, Default)]
struct Expr {
    poly: Poly,
    upper: u64,
}

#[derive(Clone, Copy)]
enum Part {
    Whole,
    Low(i32),
    High(u8),
}
struct Group {
    base: Poly,
    outputs: Vec<(Atom, Part)>,
}
struct Model {
    atoms: Vec<Atom>,
    bounds: Vec<u32>,
    groups: Vec<Group>,
}

impl Model {
    fn analyze(inner: &AffinePlan, outer: &Plan) -> Option<Self> {
        let g = &inner.guards;
        let local = |k| outer.locals.iter().position(|x| x.0 == k);
        let mut atoms = vec![];
        for &k in &g.scalars {
            if !g.scratch.contains(&k) {
                intern(&mut atoms, Atom::Local(local(k)?));
            }
        }
        let mut target = vec![];
        let mut cost = 0;
        for (pc, op) in inner.code.iter().enumerate() {
            match *op {
                Inst::Read(_, j) => {
                    intern(&mut atoms, Atom::Element(local(g.streams[j].index.slot)?));
                }
                Inst::Write(..) if pc + 1 != inner.code.len() => return None,
                Inst::Save(_, s) if !g.scratch.contains(&s) => {
                    let dst = Atom::Local(local(s)?);
                    if !target.contains(&dst) {
                        target.push(dst);
                    }
                }
                Inst::Binary(_, 0x59) => cost += 3,
                Inst::Binary(..) | Inst::Bitwise(..) => cost += 1,
                _ => {}
            }
        }
        if cost < 8 || atoms.len() > 6 || g.increments.len() != g.streams.len() {
            return None;
        }
        // Speculate narrower ranges for direct multiplication operands.
        // Choose the widest uniform input precision satisfying every
        // intermediate bound. A failing input check restarts the region.
        let mut direct = vec![false; atoms.len()];
        let mut origins = [None; 6];
        for op in &inner.code {
            match *op {
                Inst::Load(d, k) => {
                    origins[d as usize] = atoms
                        .iter()
                        .position(|x| matches!(x,Atom::Local(j) if outer.locals[*j].0==k))
                }
                Inst::Read(d, k) => origins[d as usize] = atoms.iter().position(
                    |x| matches!(x,Atom::Element(j) if outer.locals[*j].0==g.streams[k].index.slot),
                ),
                Inst::Binary(d, op) => {
                    if op == 0x59 {
                        for &j in origins[d as usize..=d as usize + 1].iter().flatten() {
                            direct[j] = true
                        }
                    }
                    origins[d as usize] = None;
                }
                Inst::Bitwise(d, ..) | Inst::Constant(d, _) => origins[d as usize] = None,
                _ => {}
            }
        }
        for bits in (1u32..=31).rev() {
            let bounds = direct
                .iter()
                .map(|&mul| (1u32 << if mul { bits.div_ceil(2) } else { bits }) - 1)
                .collect::<Vec<_>>();
            let mut model = Self {
                atoms: atoms.clone(),
                bounds,
                groups: vec![],
            };
            if let Some(outputs) = model.evaluate(inner, outer, &target) {
                let mut estimate = atoms.len();
                for (dst, expr) in outputs {
                    let (base, part) = model.split(expr.poly)?;
                    if let Some(group) = model.groups.iter_mut().find(|g| g.base == base) {
                        group.outputs.push((dst, part));
                    } else {
                        for (vars, &n) in &base.0 {
                            if vars.iter().any(|&v| v >= atoms.len())
                                || vars.is_empty()
                                || n <= 0
                                || !(n as u64).is_power_of_two()
                            {
                                return None;
                            }
                            estimate += 1 + 3 * (vars.len() - 1) + usize::from(n != 1);
                        }
                        model.groups.push(Group {
                            base,
                            outputs: vec![(dst, part)],
                        })
                    }
                }
                return (estimate < cost && !model.groups.is_empty()).then_some(model);
            }
        }
        None
    }
    fn split(&self, p: Poly) -> Option<(Poly, Part)> {
        // Recover cheap projections after cancellation. All remaining
        // factors must be inputs. Nested quotients use the ordinary loop.
        for (vars, &n) in &p.0 {
            if let [id] = vars.as_slice() {
                if let Atom::Floor(base, bits) = &self.atoms[*id] {
                    if n == 1 && p.0.len() == 1 {
                        return Some((base.clone(), Part::High(*bits)));
                    }
                    let scale = 1i64 << bits;
                    if n == -scale && p.clone().add(&Poly::atom(*id), scale)? == *base {
                        return Some((base.clone(), Part::Low((scale - 1) as i32)));
                    }
                }
            }
        }
        Some((p, Part::Whole))
    }
    fn evaluate(
        &mut self,
        inner: &AffinePlan,
        outer: &Plan,
        target: &[Atom],
    ) -> Option<Vec<(Atom, Expr)>> {
        let g = &inner.guards;
        let local = |slot| outer.locals.iter().position(|x| x.0 == slot);
        let mut regs: [Expr; 6] = Default::default();
        let mut locals = vec![None; outer.locals.len()];
        let mut outputs = vec![];
        let mut elements = vec![None; outer.locals.len()];
        for (j, atom) in self.atoms.iter().enumerate() {
            let expr = Some(Expr {
                poly: Poly::atom(j),
                upper: self.bounds[j] as u64,
            });
            match *atom {
                Atom::Local(k) => locals[k] = expr,
                Atom::Element(k) => elements[k] = expr,
                _ => return None,
            }
        }
        for inst in &inner.code {
            let (d, value) = match *inst {
                Inst::Load(d, s) => (d, locals[local(s)?].clone()?),
                Inst::Read(d, j) => (d, elements[local(g.streams[j].index.slot)?].clone()?),
                Inst::Write(d, j) => {
                    outputs.push((
                        Atom::Element(local(g.streams[j].index.slot)?),
                        regs[d as usize].clone(),
                    ));
                    continue;
                }
                Inst::Save(d, k) => {
                    locals[local(k)?] = Some(regs[d as usize].clone());
                    continue;
                }
                Inst::Constant(d, n) => {
                    let upper = u64::try_from(integer(f64::from_bits(n))?).ok()?;
                    let mut poly = Poly::default();
                    poly.term(vec![], upper as i64)?;
                    (d, Expr { poly, upper })
                }
                Inst::Binary(d, op) => {
                    let x = &regs[d as usize];
                    let y = &regs[d as usize + 1];
                    (
                        d,
                        match op {
                            0x59 => Expr {
                                poly: x.poly.mul(&y.poly)?,
                                upper: x.upper * y.upper,
                            },
                            0x58 => Expr {
                                poly: x.poly.clone().add(&y.poly, 1)?,
                                upper: x.upper + y.upper,
                            },
                            _ => return None,
                        },
                    )
                }
                Inst::Bitwise(d, op, Some(n)) => {
                    let x = &regs[d as usize];
                    let bits = (n & 31) as u8;
                    (
                        d,
                        match op {
                            Op::Shr | Op::UShr => Expr {
                                poly: x.poly.quotient(bits, &mut self.atoms)?,
                                upper: x.upper >> bits,
                            },
                            Op::Shl => Expr {
                                poly: Poly::default().add(&x.poly, 1i64 << bits)?,
                                upper: x.upper << bits,
                            },
                            Op::BitAnd if n >= 0 && (n as u32 + 1).is_power_of_two() => {
                                let low = x.poly.quotient(n.count_ones() as u8, &mut self.atoms)?;
                                Expr {
                                    poly: x.poly.clone().add(&low, -(n as i64 + 1))?,
                                    upper: x.upper.min(n as u64),
                                }
                            }
                            _ => return None,
                        },
                    )
                }
                _ => return None,
            };
            if value.upper > i32::MAX as u64 {
                return None;
            }
            regs[d as usize] = value;
        }
        for item in target {
            if let Atom::Local(k) = *item {
                outputs.push((item.clone(), locals[k].clone()?))
            }
        }
        Some(outputs)
    }
}

// r8..r13 are checked, zero-extended inputs. r14 is the accumulator,
// r15 the trip counter, rdx a product and esi the projected output. Preserve the
// first two expression registers across this loop.
fn wide(a: &mut Asm, op: &[u8], dst: u8, src: u8) {
    a.bytes(&[0x48 | ((dst >> 3) << 2) | (src >> 3)]);
    a.bytes(op);
    a.bytes(&[0xc0 | ((dst & 7) << 3) | (src & 7)]);
}
// Factor a common varying input out of linear terms and form the
// invariant coefficient in a spare register before the first trip.
fn hoist(a: &mut Asm, model: &mut Model, stable: &[bool]) -> bool {
    let spare = model.bounds.len();
    if spare >= 6 {
        return true;
    }
    for group in &mut model.groups {
        for variable in 0..spare {
            if stable[variable] {
                continue;
            }
            let mut terms = vec![];
            for (key, &n) in &group.base.0 {
                if let [x, y] = key.as_slice() {
                    let other = if *x == variable {
                        *y
                    } else if *y == variable {
                        *x
                    } else {
                        continue;
                    };
                    if stable[other] {
                        terms.push((key.clone(), other, n));
                    }
                }
            }
            if terms.len() < 2 {
                continue;
            }
            let fits = terms
                .iter()
                .map(|&(_, id, n)| u128::from(model.bounds[id]) * n as u128)
                .sum::<u128>()
                <= u128::from(u32::MAX);
            let dst = 8 + spare as u8;
            rm(a, &[0x33], dst, dst);
            for (key, id, n) in terms {
                group.base.0.remove(&key);
                rm(a, &[0x8b], 2, 8 + id as u8);
                if n != 1 {
                    a.bytes(&[0x48, 0xc1, 0xe2, n.trailing_zeros() as u8]);
                }
                wide(a, &[3], dst, 2);
            }
            group.base.0.insert(vec![variable, spare], 1);
            return fits;
        }
    }
    true
}
fn guard(a: &mut Asm, r: u8, max: u32, fail: usize) {
    rm(a, &[0x81], 7, r);
    a.bytes(&max.to_le_bytes());
    a.jcc(0x87, fail);
}
// The inliner creates fresh variables for each callee, resets them at
// entry and never exposes those slots to the caller. If execution can
// only leave the callee without reading the temporaries, there is no
// reason to materialize them on the last iteration either.
fn private_scratch(s: &Source<'_>, start: usize, end: usize, slots: &[u16]) -> bool {
    let ops = s.jit_ops();
    if slots.is_empty() {
        return true;
    }
    let Some((guard, limit)) = ops[..start].iter().enumerate().rev().find_map(|(pc, op)| {
        if let Op::InlineGuard(_, target) = *op {
            if target as usize > end {
                return Some((pc, target as usize));
            }
        }
        None
    }) else {
        return false;
    };
    let Some(info) = s.site(guard).guard else {
        return false;
    };
    if !slots
        .iter()
        .all(|&k| (info.frame_slots.0..info.frame_slots.1).contains(&(k as usize)))
    {
        return false;
    }
    for op in &ops[end + 1..limit] {
        match *op {
            Op::LoadLocal(k) if !slots.contains(&k) => {}
            Op::Const(_)
            | Op::Undef
            | Op::Pop
            | Op::Dup
            | Op::Add
            | Op::Sub
            | Op::Mul
            | Op::BitAnd
            | Op::BitOr
            | Op::Shr
            | Op::Shl => {}
            Op::Jump(t) if t as usize > limit => return true,
            _ => return false,
        }
    }
    false
}

pub(super) fn emit(
    a: &mut Asm,
    s: &Source<'_>,
    start: usize,
    end: usize,
    p: &Plan,
    streams: &promotion::Streams,
    fail: usize,
    entry: Option<&forward::Entry>,
    depth: usize,
) -> Option<(bool, bool)> {
    let Some(inner) = AffinePlan::build(s, start, end) else {
        return None;
    };
    if inner.guards.increments.len() > 2 {
        return None;
    }
    let Some(mut model) = Model::analyze(&inner, p) else {
        return None;
    };
    let slot = |k| p.locals.iter().position(|x| x.0 == k).unwrap();
    let index = |k| {
        [3, 5][inner
            .guards
            .increments
            .iter()
            .position(|&x| slot(x) == k)
            .unwrap()]
    };
    let count = LIMIT + 2 * slot(inner.guards.counter);
    let done = a.label();
    let repeat = a.label();

    let peel = !private_scratch(s, start, end, &inner.guards.scratch);
    let dead = !peel
        && private_scratch(s, start, end, &inner.guards.increments)
        && private_scratch(s, start, end, &[inner.guards.counter]);
    let mut destinations = vec![(slot(inner.guards.counter), 15)];
    for &k in &inner.guards.increments {
        destinations.push((slot(k), index(slot(k))))
    }
    let mut written = vec![];
    for (j, atom) in model.atoms.iter().take(model.bounds.len()).enumerate() {
        if let Atom::Local(k) = *atom {
            destinations.push((k, 8 + j as u8));
            if model
                .groups
                .iter()
                .any(|g| g.outputs.iter().any(|(dst, _)| dst == atom))
            {
                written.push(k);
            }
        }
    }
    let args = entry.filter(|_| dead).and_then(|entry| {
        forward::forward(a, s, p, entry, start, end, &destinations, &written, depth)
    });
    let forwarded = args.is_some();
    let single = args == Some(true);
    if !forwarded {
        mem(a, 0x8b, 15, count);
    }
    if !dead {
        streams.enter(a, fail);
    }
    if !single {
        if peel {
            a.bytes(&[0x41, 0xff, 0xcf])
        } else {
            a.bytes(&[0x45, 0x85, 0xff])
        }
        a.jcc(0x8e, done);
    }
    mem(a, 0x29, 15, 0);
    a.jcc(0x88, fail);
    for &k in &inner.guards.increments {
        let r = index(slot(k));
        if !forwarded {
            mem(a, 0x8b, r, LIMIT + 2 * slot(k));
        }
        if dead {
            let array = streams.indices.iter().find(|x| x.0 == slot(k)).unwrap().1;
            if single {
                mem(a, 0x3b, r, LIMIT - ARRAYS + array);
                a.jcc(0x83, fail);
            } else {
                mem(a, 0x8b, 2, LIMIT - ARRAYS + array);
                rm(a, &[0x2b], 2, 15);
                a.jcc(0x82, fail);
                rm(a, &[0x3b], r, 2);
                a.jcc(0x87, fail);
            }
            mem(a, 0x03, r, LIMIT - 2 * ARRAYS + array);
        }
    }
    let mut stable = vec![false; model.bounds.len()];
    for (j, &max) in model.bounds.iter().enumerate() {
        if let Atom::Local(k) = model.atoms[j] {
            stable[j] = !model
                .groups
                .iter()
                .any(|g| g.outputs.iter().any(|(dst, _)| dst == &model.atoms[j]));
            let r = 8 + j as u8;
            if !forwarded {
                mem(a, 0x8b, r, LIMIT + 2 * k);
            }
            guard(a, r, max, fail);
        }
    }
    let _narrow = hoist(a, &mut model, &stable);
    let finish = a.label();
    #[cfg(lumen_x64)]
    if !single && dead {
        let _ = vector::emit(a, &model, &stable, index, fail, finish, _narrow);
    }
    // All memory addresses are checked independently before the loop.
    // An out-of-range word can only affect private arithmetic and stores.
    // Reduce equal all-ones range masks into one check at loop exit.
    let free = (0..model.bounds.len()).filter(|&j| {
        stable[j]
            && model
                .groups
                .iter()
                .all(|g| g.base.0.keys().all(|key| !key.contains(&j)))
    });
    let max_word = model
        .bounds
        .iter()
        .enumerate()
        .filter(|(j, _)| !stable[*j])
        .map(|(_, v)| *v)
        .max();
    let mut free = free.map(|j| 8 + j as u8).collect::<Vec<_>>();
    if model.bounds.len() < 5 {
        free.push(13);
    }
    let mut checks = vec![];
    let mut deferred = vec![None; model.bounds.len()];
    for (j, &max) in model.bounds.iter().enumerate() {
        if !stable[j] && Some(max) == max_word && !free.is_empty() {
            let r = free[checks.len() % free.len()];
            if !checks.contains(&r) {
                checks.push(r);
                rm(a, &[0x33], r, r);
            }
            deferred[j] = Some(r);
        }
    }
    let check = |a: &mut Asm, r: u8, max| {
        if let Some(all) = deferred[(r - 8) as usize] {
            rm(a, &[0x0b], all, r);
        } else {
            guard(a, r, max, fail)
        }
    };
    // Unroll pairs with a shared induction update. Enter on the second
    // lane for an odd trip count. Reads and writes retain source order,
    // including when streams overlap.
    let odd = a.label();
    if !single {
        a.bytes(&[0x41, 0xf6, 0xc7, 1]);
        a.jcc(0x84, repeat);
        for &k in &inner.guards.increments {
            rm(a, &[0xff], 1, index(slot(k)));
        }
        a.jmp(odd);
        a.bind(repeat);
    }
    for offset in [0u8, 4].into_iter().take(if single { 1 } else { 2 }) {
        if offset != 0 {
            a.bind(odd);
        }
        for (j, &max) in model.bounds.iter().enumerate() {
            if let Atom::Element(k) = model.atoms[j] {
                let r = 8 + j as u8;
                a.bytes(&[
                    0x44,
                    0x8b,
                    0x44 | ((r & 7) << 3),
                    0x87 | (index(k) << 3),
                    offset,
                ]);
                check(a, r, max);
            }
        }
        for group in &model.groups {
            // Modular evaluation is exact for the low 32 bits of every
            // projection: even the largest right shift consumes only 63 bits.
            let mut first = true;
            // Add loop-carried terms last, keeping products off the recurrence path.
            let mut terms = group.base.0.iter().collect::<Vec<_>>();
            terms.sort_by_key(|(vars, _)| {
                (
                    vars.len() == 1,
                    vars.iter().any(|&j| {
                        matches!(model.atoms.get(j), Some(Atom::Local(_)))
                            && stable.get(j) == Some(&false)
                    }),
                )
            });
            for (vars, &coefficient) in terms {
                let mut r = 8 + vars[0] as u8;
                if vars.len() > 1 || coefficient != 1 {
                    let tmp = if first { 14 } else { 2 };
                    wide(a, &[0x8b], tmp, r);
                    r = tmp;
                    for &v in &vars[1..] {
                        wide(a, &[0x0f, 0xaf], r, 8 + v as u8)
                    }
                    if coefficient != 1 {
                        a.bytes(&[
                            0x48 | (r >> 3),
                            0xc1,
                            0xe0 | (r & 7),
                            coefficient.trailing_zeros() as u8,
                        ])
                    }
                }
                if r != 14 {
                    wide(a, &[if first { 0x8b } else { 3 }], 14, r);
                }
                first = false;
            }
            if first {
                rm(a, &[0x33], 14, 14);
            }
            for (dst, part) in &group.outputs {
                wide(a, &[0x8b], 6, 14);
                match *part {
                    Part::Whole => {}
                    Part::Low(mask) => {
                        a.bytes(&[0x81, 0xe6]);
                        a.bytes(&mask.to_le_bytes());
                    }
                    Part::High(n) => a.bytes(&[0x48, 0xc1, 0xee, n]),
                }
                match *dst {
                    Atom::Local(_) if model.groups.len() == 1 => {
                        let j = model.atoms.iter().position(|x| x == dst).unwrap();
                        rm(a, &[0x8b], 8 + j as u8, 6);
                    }
                    Atom::Local(k) => mem(a, 0x89, 6, LIMIT + 2 * k),
                    Atom::Element(k) => a.bytes(&[0x89, 0x74, 0x87 | (index(k) << 3), offset]),
                    _ => unreachable!(),
                }
            }
        }
        for (j, &max) in model.bounds.iter().enumerate() {
            if let Atom::Local(k) = model.atoms[j] {
                if !stable[j] {
                    if model.groups.len() != 1 {
                        mem(a, 0x8b, 8 + j as u8, LIMIT + 2 * k)
                    }
                    check(a, 8 + j as u8, max);
                }
            }
        }
    }
    if !single {
        for &k in &inner.guards.increments {
            rm(a, &[0x83], 0, index(slot(k)));
            a.bytes(&[2]);
        }
        a.bytes(&[0x41, 0x83, 0xef, 2]);
        a.jcc(0x8f, repeat);
    }
    if let Some((&first, rest)) = checks.split_first() {
        for &r in rest {
            rm(a, &[0x0b], first, r);
        }
        guard(a, first, max_word.unwrap(), fail);
    }
    if !dead {
        for &k in &inner.guards.increments {
            mem(a, 0x89, index(slot(k)), LIMIT + 2 * slot(k))
        }
    }
    a.bind(finish);
    if forwarded {
        a.bind(done);
    }
    for (j, &unchanged) in stable.iter().enumerate() {
        if let Atom::Local(k) = model.atoms[j] {
            if !unchanged {
                if forwarded {
                    tag(a, LIMIT + 2 * k + 1, 1);
                }
                mem(a, 0x89, 8 + j as u8, LIMIT + 2 * k)
            }
        }
    }
    if peel {
        tag(a, count, 1);
    }
    if !forwarded {
        a.bind(done);
    }
    if !peel && !dead {
        // Account for the final unsuccessful pre-decrement test.
        a.mem(&[0xc7], 0x87, (count * 4) as i32);
        a.bytes(&(-1i32).to_le_bytes());
    }
    Some((!peel, dead))
}
