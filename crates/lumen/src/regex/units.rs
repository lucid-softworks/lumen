//! A bounded UTF-16 matcher for acyclic, non-Unicode programs. Character
//! predicates come from the normal compiler. No match or subject is cached.
use super::*;
#[cfg(all(target_arch = "x86_64", target_os = "linux"))]
mod native;

const SLOTS: usize = 16;
pub(crate) type Slots = [u32; SLOTS];
pub(crate) const UNSET: u32 = u32::MAX;

struct Class {
    ascii: [bool; 256],
    rep: Rep,
}

#[derive(Clone, Copy)]
enum Code {
    Char(u16),
    Class(u16),
    Many(u16, u32, u32),
    Save(u16),
    Branch(u16, u16),
    Jump(u16),
    Start,
    End,
    Boundary(bool),
    Look(bool, u16),
    Match,
}

#[derive(Default)]
pub(crate) struct Program {
    #[cfg(all(target_arch = "x86_64", target_os = "linux"))]
    native: Option<native::Native>,
    ops: Vec<Code>,
    classes: Vec<Class>,
}

impl Program {
    pub(crate) fn compile(re: &Regex) -> Option<Self> {
        if re.unicode
            || re.ignore_case
            || re.multiline
            || re.ngroups >= SLOTS / 2
            || re.flags.contains('v')
        {
            return None;
        }
        let mut p = Program::default();
        p.lower(re, &re.prog, 0)?;
        #[cfg(all(target_arch = "x86_64", target_os = "linux"))]
        {
            p.native = native::Native::compile(&p, re);
        }
        Some(p)
    }
    fn class(&mut self, re: &Regex, rep: Rep) -> u16 {
        let index = self.classes.len() as u16;
        let ascii = std::array::from_fn(|n| re.first_matches(std::slice::from_ref(&rep), n as u32));
        self.classes.push(Class { ascii, rep });
        index
    }
    fn lower(&mut self, re: &Regex, ops: &[Inst], depth: usize) -> Option<u16> {
        let base = self.ops.len();
        if depth > 4 || base + ops.len() > 128 {
            return None;
        }
        self.ops.resize(base + ops.len(), Code::Match);
        let mut marked = None;
        for (pc, op) in ops.iter().enumerate() {
            let target = |n: usize| (n > pc && n < ops.len()).then_some((n + base) as u16);
            let code = match op {
                Inst::Char(c) => Code::Char((*c).try_into().ok()?),
                Inst::Class(cc) => Code::Class(self.class(re, Rep::Class(cc.clone()))),
                Inst::Any => Code::Class(self.class(re, Rep::Any)),
                Inst::Many {
                    rep,
                    min,
                    max,
                    greedy: true,
                } => Code::Many(
                    self.class(re, rep.clone()),
                    (*min).try_into().ok()?,
                    max.unwrap_or(u32::MAX as usize).try_into().ok()?,
                ),
                Inst::Save(n) if depth == 0 => Code::Save(*n as u16),
                Inst::Match => Code::Match,
                Inst::AssertStart => Code::Start,
                Inst::AssertEnd => Code::End,
                Inst::WordBoundary(b) => Code::Boundary(*b),
                Inst::Jmp(t) => Code::Jump(target(*t)?),
                Inst::Split(a, b) => Code::Branch(target(*a)?, target(*b)?),
                Inst::Look { negate, prog } => {
                    Code::Look(*negate, self.lower(re, prog, depth + 1)?)
                }
                // Elide progress checks only when the first instruction in
                // the optional body unconditionally consumes a code unit.
                Inst::SetMark(id)
                    if matches!(
                        ops.get(pc + 1)?,
                        Inst::Char(_) | Inst::Class(_) | Inst::Any | Inst::Many { min: 1.., .. }
                    ) && marked.is_none() =>
                {
                    marked = Some(*id);
                    Code::Jump(target(pc + 1)?)
                }
                Inst::CheckProgress(id) if marked.take() == Some(*id) => {
                    Code::Jump(target(pc + 1)?)
                }
                _ => return None,
            };
            self.ops[base + pc] = code;
        }
        Some(base as u16)
    }

    #[inline]
    fn accepts(&self, re: &Regex, k: u16, ch: u16) -> bool {
        let c = &self.classes[k as usize];
        if ch < 256 {
            c.ascii[ch as usize]
        } else {
            re.first_matches(std::slice::from_ref(&c.rep), ch as u32)
        }
    }

    // Captures are written only on the successful return path. The program
    // has no backreferences or loops, so failed branches cannot leak slots.
    fn run(
        &self,
        re: &Regex,
        s: &[u16],
        mut pc: usize,
        mut pos: usize,
        caps: &mut Slots,
        fuel: &mut i32,
    ) -> bool {
        loop {
            *fuel -= 1;
            if *fuel < 0 {
                return false;
            }
            let op = self.ops[pc];
            pc += 1;
            match op {
                Code::Char(c) => {
                    if s.get(pos) != Some(&c) {
                        return false;
                    }
                    pos += 1;
                }
                Code::Class(k) => {
                    if pos == s.len() || !self.accepts(re, k, s[pos]) {
                        return false;
                    }
                    pos += 1;
                }
                Code::Many(k, min, max) => {
                    let stop = s.len().min(pos.saturating_add(max as usize));
                    let lo = pos.saturating_add(min as usize);
                    while pos < stop && self.accepts(re, k, s[pos]) {
                        pos += 1;
                    }
                    if pos < lo {
                        return false;
                    }
                    while pos > lo {
                        if self.run(re, s, pc, pos, caps, fuel) {
                            return true;
                        }
                        if *fuel < 0 {
                            return false;
                        }
                        pos -= 1;
                    }
                }
                Code::Save(n) => {
                    if !self.run(re, s, pc, pos, caps, fuel) {
                        return false;
                    }
                    caps[n as usize] = pos as u32;
                    return true;
                }
                Code::Branch(a, b) => {
                    if self.run(re, s, a as usize, pos, caps, fuel) {
                        return true;
                    }
                    pc = b as usize;
                }
                Code::Jump(n) => pc = n as usize,
                Code::Start => {
                    if pos != 0 {
                        return false;
                    }
                }
                Code::End => {
                    if pos != s.len() {
                        return false;
                    }
                }
                Code::Boundary(want) => {
                    let left = pos > 0 && is_word(s[pos - 1] as u32);
                    let right = pos < s.len() && is_word(s[pos] as u32);
                    if (left != right) != want {
                        return false;
                    }
                }
                Code::Look(neg, n) => {
                    if self.run(re, s, n as usize, pos, caps, fuel) == neg {
                        return false;
                    }
                }
                Code::Match => return true,
            }
        }
    }

    pub(crate) fn find(
        &self,
        re: &Regex,
        s: &[u16],
        mut from: usize,
        caps: &mut Slots,
    ) -> Option<bool> {
        #[cfg(all(target_arch = "x86_64", target_os = "linux"))]
        if let Some(native) = &self.native {
            return native.find(s, from, caps, re.ngroups);
        }
        let mut fuel = 100_000;
        while from <= s.len() {
            if !re.sticky {
                if let Some(byte) = re.first_byte {
                    let Some(delta) = s[from..].iter().position(|&x| x == byte as u16) else {
                        break;
                    };
                    from += delta;
                } else if matches!(re.first, FirstFilter::Anchored) && from != 0 {
                    break;
                } else if let Some(lut) = &re.first_lut {
                    while from < s.len() && s[from] < 256 && !lut[s[from] as usize] {
                        from += 1;
                    }
                    if from == s.len() {
                        break;
                    }
                }
            }
            if self.run(re, s, 0, from, caps, &mut fuel) {
                return (fuel >= 0).then_some(true);
            }
            if fuel < 0 {
                return None;
            }
            if re.sticky {
                break;
            }
            from += 1;
        }
        Some(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf16_matcher_agrees_with_backtracker() {
        let patterns = [
            r"(a+)(a)b|([b-d]{2,4})",
            r"([a-z]+)|(\d+)|([^\s])",
            r"\b(\w+)(?=\s|$)",
            r"\B.?(?!b)",
            r"^([^ ]+)(?: +.*)?$",
            r"\r?\n",
            r"\s+|\S+",
            r"[^\u2000-\u3000]+",
            r"(?:ab)?a",
            r"(?:x|y|z){1}",
            r"(a|ab)(b?)c",
            r"([^-]*)(-?)",
            r"(?:ab|cd)(?:\d{1,2})?",
            r"([\s\S]*)a(?=b|c)",
            r".{1,3}(?=\w)",
            r"\D*\d\d",
            r"^$",
        ];
        let mut state = 39191u32;
        let alphabet = [
            97, 98, 99, 100, 120, 121, 122, 33, 95, 48, 50, 13, 10, 32, 0x2000, 0x2028, 0x205f,
            0xfeff, 0x00a0, 0xd800, 0xdfff, 0x732b,
        ];
        for pattern in patterns {
            for flags in ["g", "y", "s"] {
                let re = Regex::new(pattern, flags).unwrap();
                let p = Program::compile(&re).unwrap_or_else(|| panic!("{pattern}"));
                #[cfg(all(target_arch = "x86_64", target_os = "linux"))]
                assert!(p.native.is_some());
                for n in 0..48 {
                    let s: Vec<_> = (0..n)
                        .map(|_| {
                            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
                            alphabet[state as usize % alphabet.len()]
                        })
                        .collect();
                    let input = crate::lstr::LStr::from(crate::jstr::from_units(&s));
                    let text = ReText::new_rc(false, &input);
                    for at in [0, n / 2, n, n + 1] {
                        let expected = re.exec_text_shared(&text, at);
                        let mut caps = [UNSET; SLOTS];
                        let found = p.find(&re, &s, at, &mut caps).unwrap();
                        assert_eq!(found, expected.is_some(), "{pattern}/{flags} {at} {s:?}");
                        if let Some(m) = expected {
                            for (g, span) in m.iter().enumerate() {
                                let pair =
                                    span.map_or([UNSET, UNSET], |(a, b)| [a as u32, b as u32]);
                                assert_eq!(
                                    caps[2 * g..2 * g + 2],
                                    pair,
                                    "{pattern}/{flags} {at} {s:?}"
                                );
                            }
                        }
                    }
                }
            }
        }
    }
}
