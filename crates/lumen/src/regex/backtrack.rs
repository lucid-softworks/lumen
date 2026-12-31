//! Choices and undo records share one LIFO stack. Each assertion establishes
//! a boundary so retries never enter a completed assertion.
use super::{is_line_terminator_u32, is_word_ic, Inst, Matcher, ReInput, Rep, STEP_LIMIT};

const MAX_FRAMES: usize = 1 << 21;

#[derive(Clone, Copy)]
pub(super) enum Frame {
    Branch(usize, usize),
    // Instruction, current subject position and remaining retries.
    Repeat(usize, usize, usize),
    Capture(usize, Option<usize>),
    Mark(usize, Option<usize>),
    PopFlags,
    PushFlags((bool, bool, bool)),
}

struct Assertion<'a> {
    parent: &'a [Inst],
    resume: usize,
    pos: usize,
    back: bool,
    negate: bool,
    base: usize,
}

impl<I: ReInput> Matcher<I> {
    #[inline]
    fn push(&mut self, frame: Frame) {
        if self.stack.len() >= MAX_FRAMES {
            self.steps = STEP_LIMIT + 1;
        } else {
            self.stack.push(frame);
        }
    }

    fn mark(&mut self, slot: usize, value: Option<usize>, guarded: bool) {
        if guarded && self.marks[slot] != value {
            self.push(Frame::Mark(slot, self.marks[slot]));
        }
        self.marks[slot] = value;
    }

    fn save(&mut self, slot: usize, value: Option<usize>, guarded: bool) {
        if guarded && self.caps[slot] != value {
            self.push(Frame::Capture(slot, self.caps[slot]));
        }
        self.caps[slot] = value;
    }

    pub(super) fn run(&mut self, mut prog: &[Inst], mut pc: usize, mut pos: usize) -> bool {
        let mut assertions: Vec<Assertion<'_>> = Vec::new();
        self.stack.clear();
        'execute: loop {
            self.steps += 1;
            if self.steps & 1023 == 0 && crate::interpreter::deadline_elapsed() {
                self.steps = STEP_LIMIT + 1;
            }
            if self.steps > STEP_LIMIT {
                return false;
            }
            let guarded = !self.stack.is_empty() || !assertions.is_empty();
            'try_path: {
                match &prog[pc] {
                    Inst::Match => {
                        let Some(outer) = assertions.pop() else {
                            return true;
                        };
                        // Assertions are atomic. Retain undo records for the outer
                        // choice, discarding all internal retry points.
                        let mut write = outer.base;
                        for read in outer.base..self.stack.len() {
                            let frame = self.stack[read];
                            if !matches!(frame, Frame::Branch(..) | Frame::Repeat(..)) {
                                self.stack[write] = frame;
                                write += 1;
                            }
                        }
                        self.stack.truncate(write);
                        prog = outer.parent;
                        pc = outer.resume;
                        pos = outer.pos;
                        self.back = outer.back;
                        if outer.negate {
                            break 'try_path;
                        }
                        continue 'execute;
                    }
                    Inst::Char(c) => match self.step(pos) {
                        Some((e, next)) if self.eqc_uu(e, *c) => {
                            pc += 1;
                            pos = next;
                            continue 'execute;
                        }
                        _ => break 'try_path,
                    },
                    Inst::Any => match self.step(pos) {
                        Some((e, next)) if self.dotall() || !is_line_terminator_u32(e) => {
                            pc += 1;
                            pos = next;
                            continue 'execute;
                        }
                        _ => break 'try_path,
                    },
                    Inst::Class(cc) => match self.step(pos) {
                        Some((e, next)) if cc.matches(e, self.icase(), self.unicode) => {
                            pc += 1;
                            pos = next;
                            continue 'execute;
                        }
                        _ => break 'try_path,
                    },
                    Inst::Save(slot) => {
                        self.save(*slot, Some(pos), guarded);
                        pc += 1;
                        continue 'execute;
                    }
                    Inst::Split(a, b) => {
                        let (a, b) = (*a, *b);
                        // When the alternatives start with different literals
                        // at most one can succeed. Stay in the current frame.
                        if let (Inst::Char(x), Inst::Char(y)) = (&prog[a], &prog[b]) {
                            if x != y && !self.icase() {
                                let Some((c, next)) = self.step(pos) else {
                                    break 'try_path;
                                };
                                pc = if c == *x {
                                    a + 1
                                } else if c == *y {
                                    b + 1
                                } else {
                                    break 'try_path;
                                };
                                self.steps += 1;
                                pos = next;
                                continue 'execute;
                            }
                        }
                        self.push(Frame::Branch(b, pos));
                        pc = a;
                        continue 'execute;
                    }
                    Inst::SetMark(id) => {
                        self.mark(*id, Some(pos), guarded);
                        pc += 1;
                        continue 'execute;
                    }
                    Inst::ResetCount(slot) => {
                        self.mark(*slot, Some(0), guarded);
                        pc += 1;
                        continue 'execute;
                    }
                    Inst::Counted {
                        slot,
                        min,
                        max,
                        greedy,
                        end,
                    } => {
                        let count = self.marks[*slot].unwrap_or_default();
                        if *max == Some(count) {
                            pc = *end;
                            continue 'execute;
                        }
                        // Required iterations may be empty. Record both slots before
                        // splitting so a lazy retry enters the body with the same state.
                        let optional = count >= *min;
                        self.mark(*slot, Some(count + 1), guarded);
                        self.mark(*slot + 1, optional.then_some(pos), guarded);
                        let body = pc + 1;
                        pc = body;
                        if optional {
                            if *greedy {
                                self.push(Frame::Branch(*end, pos));
                            } else {
                                self.push(Frame::Branch(body, pos));
                                pc = *end;
                            }
                        }
                        continue 'execute;
                    }
                    Inst::CheckProgress(id) => {
                        if self.marks[*id] == Some(pos) {
                            break 'try_path;
                        } else {
                            pc += 1;
                            continue 'execute;
                        }
                    }
                    Inst::Many {
                        rep,
                        min,
                        max,
                        greedy,
                    } => {
                        let (min, max, greedy) = (*min, *max, *greedy);
                        // A lazy repeat can finish at its minimum. Scanning the full
                        // suffix first makes repeated short matches quadratic.
                        let room = if self.back {
                            pos
                        } else {
                            self.input.len() - pos
                        };
                        let limit = max.unwrap_or(room).min(room);
                        if min > limit {
                            break 'try_path;
                        }
                        let cap = if greedy { limit } else { min };
                        let back = self.back;
                        let idx = |k: usize| if back { pos - 1 - k } else { pos + k };
                        let mut avail = 0;
                        // Hoist the active flags and class dispatch out of the
                        // ASCII run. Resume the ordinary predicate at a wide element.
                        if let Rep::Class(class) = rep {
                            if !self.icase() && class.props.is_empty() {
                                let bits = class.ascii;
                                while avail < cap {
                                    let c = self.input.at(idx(avail));
                                    if c >= 128 || bits[(c >> 6) as usize] & (1 << (c & 63)) == 0 {
                                        break;
                                    }
                                    avail += 1;
                                }
                            }
                        }
                        while avail < cap && self.rep_matches(rep, self.input.at(idx(avail))) {
                            avail += 1;
                        }
                        self.steps += avail as u64;
                        if self.steps > STEP_LIMIT || avail < min {
                            break 'try_path;
                        }
                        // A fixed count has no alternatives. A greedy run also
                        // cannot give back a character to a disjoint literal,
                        // even across capture boundaries.
                        let disjoint_literal = || {
                            let mut next = pc + 1;
                            while matches!(prog.get(next), Some(Inst::Save(_))) {
                                next += 1;
                            }
                            let excludes = |at| matches!(prog.get(at), Some(Inst::Char(c)) if !self.rep_matches(rep, *c));
                            match prog.get(next) {
                                Some(Inst::Split(a, b)) => excludes(*a) && excludes(*b),
                                _ => excludes(next),
                            }
                        };
                        if min == limit
                            || (greedy && (avail == min || (!self.icase() && disjoint_literal())))
                        {
                            pos = if back { pos - avail } else { pos + avail };
                            pc += 1;
                            continue 'execute;
                        }
                        pos = if back { pos - avail } else { pos + avail };
                        let remaining = if greedy { avail - min } else { limit - min };
                        self.push(Frame::Repeat(pc, pos, remaining));
                        pc += 1;
                        if !greedy && self.continuation_viable(prog, pc, pos, 16, 0) == Some(false)
                        {
                            break 'try_path;
                        }
                        continue 'execute;
                    }
                    Inst::PushFlags(i, m, s) => {
                        let cur = *self.flags.last().unwrap();
                        let new = (i.unwrap_or(cur.0), m.unwrap_or(cur.1), s.unwrap_or(cur.2));
                        self.flags.push(new);
                        if guarded {
                            self.push(Frame::PopFlags);
                        }
                        pc += 1;
                        continue 'execute;
                    }
                    Inst::PopFlags => {
                        let popped = self.flags.pop().unwrap();
                        if guarded {
                            self.push(Frame::PushFlags(popped));
                        }
                        pc += 1;
                        continue 'execute;
                    }
                    Inst::Jmp(t) => {
                        pc = *t;
                        continue 'execute;
                    }
                    Inst::AssertStart => {
                        let ok = pos == 0
                            || (self.multiline() && is_line_terminator_u32(self.input.at(pos - 1)));
                        if !ok {
                            break 'try_path;
                        }
                        pc += 1;
                        continue 'execute;
                    }
                    Inst::AssertEnd => {
                        let ok = pos == self.input.len()
                            || (self.multiline() && is_line_terminator_u32(self.input.at(pos)));
                        if !ok {
                            break 'try_path;
                        }
                        pc += 1;
                        continue 'execute;
                    }
                    Inst::BufferBoundary(boundary) => {
                        if !self.at_buffer_boundary(*boundary, pos) {
                            break 'try_path;
                        }
                        pc += 1;
                        continue 'execute;
                    }
                    Inst::WordBoundary(want) => {
                        let (icase, unicode) = (self.icase(), self.unicode);
                        let before = pos > 0 && is_word_ic(self.input.at(pos - 1), icase, unicode);
                        let after = pos < self.input.len()
                            && is_word_ic(self.input.at(pos), icase, unicode);
                        let boundary = before != after;
                        if boundary != *want {
                            break 'try_path;
                        }
                        pc += 1;
                        continue 'execute;
                    }
                    Inst::Backref(g) => {
                        let g = *g;
                        if g == 0 || 2 * g + 1 >= self.caps.len() {
                            pc += 1; // invalid group: matches empty
                            continue 'execute;
                        }
                        match (self.caps[2 * g], self.caps[2 * g + 1]) {
                            (Some(a), Some(b)) => {
                                let (a, b) = (a.min(b), a.max(b));
                                let n = b - a;
                                let start = if self.back {
                                    if pos < n {
                                        break 'try_path;
                                    }
                                    pos - n
                                } else {
                                    if pos + n > self.input.len() {
                                        break 'try_path;
                                    }
                                    pos
                                };
                                if !(0..n).all(|index| {
                                    self.eqc_uu(
                                        self.input.at(start + index),
                                        self.input.at(a + index),
                                    )
                                }) {
                                    break 'try_path;
                                }
                                pos = if self.back { pos - n } else { pos + n };
                                pc += 1;
                                continue 'execute;
                            }
                            _ => {
                                pc += 1; // unset group matches empty
                                continue 'execute;
                            }
                        }
                    }
                    Inst::BackrefAlt(idxs) => {
                        // At most one same-named group can have captured; match through that one.
                        let g = idxs.iter().copied().find(|&g| {
                            2 * g + 1 < self.caps.len()
                                && self.caps[2 * g].is_some()
                                && self.caps[2 * g + 1].is_some()
                        });
                        match g {
                            None => {
                                pc += 1; // no group captured: matches empty
                                continue 'execute;
                            }
                            Some(g) => {
                                let (a, b) =
                                    (self.caps[2 * g].unwrap(), self.caps[2 * g + 1].unwrap());
                                let (a, b) = (a.min(b), a.max(b));
                                let n = b - a;
                                let start = if self.back {
                                    if pos < n {
                                        break 'try_path;
                                    }
                                    pos - n
                                } else {
                                    if pos + n > self.input.len() {
                                        break 'try_path;
                                    }
                                    pos
                                };
                                if !(0..n).all(|index| {
                                    self.eqc_uu(
                                        self.input.at(start + index),
                                        self.input.at(a + index),
                                    )
                                }) {
                                    break 'try_path;
                                }
                                pos = if self.back { pos - n } else { pos + n };
                                pc += 1;
                                continue 'execute;
                            }
                        }
                    }
                    Inst::ClearCaps(lo, hi) => {
                        for slot in 2 * lo..2 * hi + 2 {
                            self.save(slot, None, guarded);
                        }
                        pc += 1;
                        continue 'execute;
                    }
                    Inst::Look { negate, prog: sub } | Inst::LookBehind { negate, prog: sub } => {
                        if assertions.len() >= 512 {
                            self.steps = STEP_LIMIT + 1;
                            break 'try_path;
                        }
                        assertions.push(Assertion {
                            parent: prog,
                            resume: pc + 1,
                            pos,
                            back: self.back,
                            negate: *negate,
                            base: self.stack.len(),
                        });
                        self.back = matches!(prog[pc], Inst::LookBehind { .. });
                        prog = sub;
                        pc = 0;
                        continue 'execute;
                    }
                }
            }

            // A failed path rolls back to its nearest alternative. Reaching
            // an assertion boundary means its subprogram has no match.
            loop {
                if self.steps > STEP_LIMIT {
                    return false;
                }
                if self.stack.len() == assertions.last().map_or(0, |a| a.base) {
                    let Some(outer) = assertions.pop() else {
                        return false;
                    };
                    prog = outer.parent;
                    pc = outer.resume;
                    pos = outer.pos;
                    self.back = outer.back;
                    if outer.negate {
                        continue 'execute;
                    }
                    continue;
                }
                match self.stack.pop().unwrap() {
                    Frame::Branch(target, at) => {
                        pc = target;
                        pos = at;
                        continue 'execute;
                    }
                    Frame::Repeat(at, cursor, remaining) => {
                        let Inst::Many { rep, greedy, .. } = &prog[at] else {
                            unreachable!()
                        };
                        pos = cursor;
                        pc = at + 1;
                        // Keep only one retry record even for a very long run.
                        for left in (0..remaining).rev() {
                            self.steps += 1;
                            if self.steps > STEP_LIMIT {
                                return false;
                            }
                            if *greedy {
                                pos = if self.back { pos + 1 } else { pos - 1 };
                            } else {
                                let Some((c, next)) = self.step(pos) else {
                                    break;
                                };
                                if !self.rep_matches(rep, c) {
                                    break;
                                }
                                pos = next;
                                if self.continuation_viable(prog, pc, pos, 16, 0) == Some(false) {
                                    continue;
                                }
                            }
                            if left != 0 {
                                self.push(Frame::Repeat(at, pos, left));
                            }
                            continue 'execute;
                        }
                    }
                    Frame::Capture(slot, old) => self.caps[slot] = old,
                    Frame::Mark(id, old) => self.marks[id] = old,
                    Frame::PopFlags => {
                        self.flags.pop();
                    }
                    Frame::PushFlags(flags) => self.flags.push(flags),
                }
            }
        }
    }
}
