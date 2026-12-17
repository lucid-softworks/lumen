//! Register assignment, redundant load elimination and range checks
//! for single-entry, straight-line inner loops.
use super::*;
// Reuse the affine planner's proof that every use of each induction
// variable is an array subscript, advanced once per trip. Convert these
// locals to word offsets for the duration of the inner loop.
pub(super) struct Streams {
    count: usize,
    pub(super) indices: Vec<(usize, usize)>,
}
impl Streams {
    fn plan(s: &Source<'_>, head: usize, end: usize, p: &Plan) -> Option<Self> {
        let g = super::super::Plan::build(s, head, end)?.guards;
        if !matches!(g.bound, super::super::Bound::Countdown) || g.reverse || g.streams.is_empty() {
            return None;
        }
        let local = |k| p.locals.iter().position(|x| x.0 == k);
        let count = local(g.counter)?;
        let mut indices = vec![];
        for stream in g.streams {
            let super::super::Base::Local(slot) = stream.array else {
                return None;
            };
            let index = local(stream.index.slot)?;
            if stream.index.scale.is_some()
                || stream.index.delta != 0
                || stream.index.offset.is_some()
                || indices.iter().any(|&(i, _)| i == index)
            {
                return None;
            }
            let path = if let Some(j) = local(slot) {
                p.locals[j].1?
            } else {
                p.inputs.iter().position(|x| *x == Input::Local(slot))?
            };
            let array = p.arrays.iter().position(|x| x.0 == path)?;
            indices.push((index, array));
        }
        Some(Self { count, indices })
    }
    pub(super) fn enter(&self, a: &mut Asm, fail: usize) {
        // Unsigned count <= length, then index <= length - count.
        // This excludes negative values without adding two untrusted inputs.
        for &(index, array) in &self.indices {
            mem(a, 0x8b, 11, LIMIT - ARRAYS + array);
            mem(a, 0x2b, 11, LIMIT + 2 * self.count);
            a.jcc(0x82, fail);
            mem(a, 0x3b, 11, LIMIT + 2 * index);
            a.jcc(0x82, fail);
            mem(a, 0x8b, 11, LIMIT - 2 * ARRAYS + array);
            mem(a, 0x01, 11, LIMIT + 2 * index);
        }
    }
    pub(super) fn leave(&self, a: &mut Asm) {
        for &(index, array) in &self.indices {
            mem(a, 0x8b, 11, LIMIT - 2 * ARRAYS + array);
            mem(a, 0x29, 11, LIMIT + 2 * index);
        }
    }
}
#[derive(Default)]
pub(super) struct Promotion {
    pub(super) start: usize,
    pub(super) end: usize,
    pub(super) homes: Vec<(usize, u8)>,
    pub(super) checked: Vec<usize>,
    pub(super) scratch: Vec<usize>,
    // Source/destination PCs for non-overlapping element reloads.
    pub(super) reloads: Vec<(usize, usize)>,
    pub(super) streams: Option<Streams>,
}
impl Promotion {
    pub(super) fn home(&self, j: usize) -> Option<u8> {
        self.homes.iter().find(|x| x.0 == j).map(|x| x.1)
    }
    pub(super) fn find(
        s: &Source<'_>,
        ops: &[Op],
        head: usize,
        states: &[Option<Vec<Val>>],
        p: &Plan,
    ) -> Vec<Self> {
        use Op::*;
        let mut out = vec![];
        for (end, &op) in ops.iter().enumerate() {
            let Jump(target) = op else { continue };
            let Some(start) = (target as usize).checked_sub(head) else {
                continue;
            };
            if start == 0 || start >= end || states[start].is_none() {
                continue;
            }
            let body = &ops[start..end];
            let Some(test) = body
                .iter()
                .position(|o| matches!(o,JumpIfFalse(t) if *t as usize==head+end+1))
            else {
                continue;
            };
            if body.iter().enumerate().any(|(i, op)| {
                i != test
                    && !matches!(
                        op,
                        LoadLocal(_)
                            | StoreLocal(_)
                            | UpdateLocal(..)
                            | Const(_)
                            | GetElemLocal(_)
                            | SetElemLocalDrop(_)
                            | SetElemLocal(_)
                            | Add
                            | Sub
                            | Mul
                            | Shl
                            | Shr
                            | BitOr
                            | BitXor
                            | BitAnd
                            | Lt
                            | Le
                            | Gt
                            | Ge
                            | EqEq
                            | NotEq
                            | Dup
                            | ToPropKeyLocal(_)
                    )
            }) {
                continue;
            }
            // A branch entering the middle could bypass initialization.
            if ops.iter().enumerate().any(|(i, op)| {
                !(start..=end).contains(&i)
                    && matches!(op, Jump(t)|JumpIfFalse(t)|JumpIfFalsePeek(t)
                    if (head+start..=head+end+1).contains(&(*t as usize)))
            }) {
                continue;
            }
            let max = states[start..=end]
                .iter()
                .flatten()
                .map(Vec::len)
                .max()
                .unwrap_or(0)
                + 1;
            if max >= REGS.len() {
                continue;
            }
            let mut info = Self {
                start,
                end,
                ..Default::default()
            };
            // A read of a[i] and a later a[i++] use the same element.
            // Stop at every array write (including through aliases), change
            // of receiver or index, or branch. XMM0 holds the saved word.
            let mut cached = None;
            for pc in start + test + 2..end {
                let op = ops[pc];
                if let GetElemLocal(array) = op {
                    let index = match ops[pc - 1] {
                        LoadLocal(k) | UpdateLocal(k, UpdKind::PostInc | UpdKind::PostDec) => {
                            Some(k)
                        }
                        _ => None,
                    };
                    if let Some(index) = index {
                        if let Some((a, i, from)) = cached {
                            if array == a && index == i {
                                info.reloads.push((from, pc));
                                cached = None;
                                continue;
                            }
                        }
                        if matches!(ops[pc - 1], LoadLocal(_)) {
                            cached = Some((array, index, pc))
                        }
                    }
                }
                if let Some((a, i, _)) = cached {
                    match op {
                        StoreLocal(k) if k == a || k == i => cached = None,
                        UpdateLocal(k, kind) if k == a || k == i => {
                            if k != i
                                || !matches!(kind, UpdKind::PostInc | UpdKind::PostDec)
                                || !matches!(ops[pc+1],GetElemLocal(x) if x==a)
                            {
                                cached = None
                            }
                        }
                        SetElemLocalDrop(_) | SetElemLocal(_) => cached = None,
                        _ => {}
                    }
                }
            }
            let mut counts = vec![];
            for (j, &(k, id)) in p.locals.iter().enumerate() {
                let mut uses = body.iter().filter(|o| {
                    matches!(o,
                        LoadLocal(x) | UpdateLocal(x,_) | StoreLocal(x) | GetElemLocal(x)
                        | SetElemLocal(x) | SetElemLocalDrop(x) if *x==k
                    )
                });
                let Some(first) = uses.next() else { continue };
                if matches!(first, StoreLocal(_)) {
                    info.scratch.push(j)
                } else {
                    info.checked.push(j)
                }
                if id.is_none() {
                    counts.push((uses.count() + 1, j))
                }
            }
            counts.sort_unstable_by(|a, b| b.cmp(a));
            for ((_, j), &r) in counts.into_iter().zip(&REGS[max..]) {
                info.homes.push((j, r))
            }
            info.streams = Streams::plan(s, head + start, head + end, p);
            out.push(info)
        }
        out
    }
}
