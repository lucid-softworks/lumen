//! Native matcher using the shared register templates. rdi = UTF-16 buffer, esi = length, edx = current
//! position, rcx = capture slots. r8d bounds backtracking, r9d marks groups
//! on the current path. Internal calls return zero on failure, a positive
//! capture mask on success, or -1 to abandon speculative execution.
use super::*;
#[cfg(lumen_arm64)]
use crate::jit::kernels::integer::Asm;
use crate::jit::sys;
#[cfg(lumen_x64)]
use crate::jit::x64::Asm;

type Table = Box<[u32; 2048]>;
pub(super) struct Native {
    prefix: Option<(u16, u16)>,
    mem: *mut u8,
    len: usize,
    _tables: Vec<Table>,
}
impl Drop for Native {
    fn drop(&mut self) {
        // SAFETY: this mapping belongs to this program and is no longer running.
        unsafe { sys::free_exec(self.mem, self.len) }
    }
}

const EQ: u8 = 0x84;
const NE: u8 = 0x85;
const AE: u8 = 0x83;
const BELOW: u8 = 0x82;
const ABOVE: u8 = 0x87;
const NEG: u8 = 0x88;
fn call(a: &mut Asm, label: usize) {
    a.bytes(&[0xe8]);
    a.rel32(label);
}
// Outside Latin-1 only the explicit range endpoints and JS whitespace
// boundaries can change a non-Unicode, case-sensitive predicate.
fn table(high: bool, f: impl Fn(u16) -> bool) -> Table {
    let mut bits = Box::new([if high { u32::MAX } else { 0 }; 2048]);
    for n in 0..=255u16 {
        if f(n) != high {
            bits[n as usize / 32] ^= 1 << (n % 32);
        }
    }
    bits
}
fn class_table(re: &Regex, c: &Class) -> Option<Table> {
    let mut bits = table(false, |n| c.ascii[n as usize]);
    let mut edges = vec![
        256, 65536, 0x1680, 0x1681, 0x2000, 0x200b, 0x2028, 0x202a, 0x202f, 0x2030, 0x205f, 0x2060,
        0x3000, 0x3001, 0xfeff, 0xff00,
    ];
    match &c.rep {
        Rep::Char(n) => edges.extend([*n, n + 1]),
        Rep::Class(cc) => {
            if !cc.props.is_empty() {
                return None;
            }
            for &(lo, hi) in &cc.ranges {
                edges.extend([lo, hi + 1]);
            }
        }
        Rep::Any => {}
    }
    edges.retain(|n| (256..=65536).contains(n));
    edges.sort_unstable();
    for pair in edges.windows(2) {
        let mut left = pair[0] as usize;
        let right = pair[1] as usize;
        if left >= right || !re.first_matches(std::slice::from_ref(&c.rep), left as u32) {
            continue;
        }
        while left < right && !left.is_multiple_of(32) {
            bits[left / 32] |= 1 << (left % 32);
            left += 1;
        }
        if right / 32 > left / 32 {
            bits[left / 32..right / 32].fill(u32::MAX);
            left = right / 32 * 32;
        }
        while left < right {
            bits[left / 32] |= 1 << (left % 32);
            left += 1;
        }
    }
    Some(bits)
}

// SSE2 is part of the x86-64 baseline. Only eliminate positions where all
// possible first literal units are absent. The matcher checks the full path.
#[cfg(lumen_arm64)]
fn candidate(s: &[u16], a: u16, b: u16) -> usize {
    use std::arch::aarch64::*;
    let mut at = 0;
    // SAFETY: each load covers eight in-bounds UTF-16 units.
    unsafe {
        let x = vdupq_n_u16(a);
        let y = vdupq_n_u16(b);
        while at + 8 <= s.len() {
            let v = vld1q_u16(s.as_ptr().add(at));
            if vmaxvq_u16(vorrq_u16(vceqq_u16(x, v), vceqq_u16(y, v))) != 0 {
                break;
            }
            at += 8;
        }
    }
    at
}
#[cfg(lumen_x64)]
fn candidate(s: &[u16], a: u16, b: u16) -> usize {
    use std::arch::x86_64::*;
    let mut at = 0;
    // SAFETY: the loop only loads a full block within s, with unaligned loads.
    unsafe {
        let x = _mm_set1_epi16(a as i16);
        let y = _mm_set1_epi16(b as i16);
        while at + 8 <= s.len() {
            let v = _mm_loadu_si128(s.as_ptr().add(at).cast());
            let mask =
                _mm_movemask_epi8(_mm_or_si128(_mm_cmpeq_epi16(v, x), _mm_cmpeq_epi16(v, y)));
            if mask != 0 {
                return at + mask.trailing_zeros() as usize / 2;
            }
            at += 8;
        }
    }
    at
}
fn test(a: &mut Asm, bits: &Table) {
    // eax is zero-extended from one unit. bt reads a single in-range dword.
    a.bytes(&[0x49, 0xbb]);
    a.bytes(&(bits.as_ptr() as usize).to_le_bytes());
    a.bytes(&[0x41, 0x0f, 0xa3, 0x03]);
}
// Emit scalar range tests for contiguous classes and small complements.
// The bit table remains the source of truth, including non-ASCII units.
fn reject(a: &mut Asm, bits: &Table, fail: usize) {
    let count = bits.iter().map(|w| w.count_ones()).sum::<u32>();
    let invert = count > 32768;
    let word = |x: u32| if invert { !x } else { x };
    if let (Some(start), Some(end)) = (
        bits.iter().position(|&w| word(w) != 0),
        bits.iter().rposition(|&w| word(w) != 0),
    ) {
        let lo = start as u32 * 32 + word(bits[start]).trailing_zeros();
        let hi = end as u32 * 32 + 31 - word(bits[end]).leading_zeros();
        let n = if invert { 65536 - count } else { count };
        if hi - lo + 1 == n {
            if lo != 0 {
                a.bytes(&[0x2d]);
                a.bytes(&lo.to_le_bytes());
            }
            a.bytes(&[0x3d]);
            a.bytes(&n.to_le_bytes());
            a.jcc(if invert { BELOW } else { AE }, fail);
            return;
        }
        if invert && n == 2 {
            for c in [lo, hi] {
                a.bytes(&[0x3d]);
                a.bytes(&c.to_le_bytes());
                a.jcc(EQ, fail);
            }
            return;
        }
    }
    test(a, bits);
    a.jcc(AE, fail);
}
fn load(a: &mut Asm) {
    a.bytes(&[0x0f, 0xb7, 0x04, 0x57]);
}
fn guard(a: &mut Asm, fail: usize) {
    a.bytes(&[0x39, 0xf2]);
    a.jcc(AE, fail);
}
fn spend(a: &mut Asm, abort: usize) {
    a.bytes(&[0x41, 0xff, 0xc8]);
    a.jcc(NEG, abort);
}
fn branch(a: &mut Asm, label: usize, ret: usize) {
    a.bytes(&[0x52, 0x41, 0x51]); // push rdx, r9
    call(a, label);
    a.bytes(&[0x41, 0x59, 0x5a, 0x85, 0xc0]);
    a.jcc(NE, ret);
}

impl Native {
    pub(super) fn compile(p: &Program, re: &Regex) -> Option<Self> {
        if p.classes.len() > 16 {
            return None;
        }
        let mut tables = p
            .classes
            .iter()
            .map(|class| class_table(re, class))
            .collect::<Option<Vec<Table>>>()?;
        let prefix = match &re.first {
            FirstFilter::Atoms(atoms) if !re.sticky => match atoms.as_slice() {
                [Rep::Char(x)] => Some((*x as u16, *x as u16)),
                [Rep::Char(x), Rep::Char(y)] => Some((*x as u16, *y as u16)),
                _ => None,
            },
            _ => None,
        };
        let word = tables.len();
        if p.ops.iter().any(|op| matches!(op, Code::Boundary(_))) {
            tables.push(table(false, |x| is_word(x as u32)));
        }
        let mut a = Asm::new();
        let labels: Vec<_> = p.ops.iter().map(|_| a.label()).collect();
        let scan = a.label();
        let next = a.label();
        let fail = a.label();
        let ret = a.label();
        let abort = a.label();
        a.bytes(&[0x41, 0xb8]);
        a.bytes(&50000u32.to_le_bytes());
        a.bind(scan);
        a.bytes(&[0x39, 0xf2]);
        a.jcc(ABOVE, fail);
        spend(&mut a, abort);
        if !re.sticky {
            if let Some(byte) = re.first_byte {
                guard(&mut a, fail);
                a.bytes(&[0x66, 0x83, 0x3c, 0x57, byte]);
                a.jcc(NE, next);
            } else if let Some(lut) = &re.first_lut {
                guard(&mut a, fail);
                tables.push(table(true, |n| lut[n as usize]));
                load(&mut a);
                test(&mut a, tables.last()?);
                a.jcc(AE, next);
            }
        }
        a.bytes(&[0x45, 0x31, 0xc9, 0x52]);
        call(&mut a, labels[0]);
        a.bytes(&[0x5a, 0x85, 0xc0]);
        a.jcc(NE, ret);
        a.bind(next);
        if !re.sticky && !matches!(re.first, FirstFilter::Anchored) {
            a.bytes(&[0xff, 0xc2]);
            a.jmp(scan);
        }
        a.bind(fail);
        a.bytes(&[0x31, 0xc0]);
        a.bind(ret);
        a.bytes(&[0xc3]);
        a.bind(abort);
        a.bytes(&[0xb8, 255, 255, 255, 255, 0xc3]);
        for (pc, &op) in p.ops.iter().enumerate() {
            a.bind(labels[pc]);
            match op {
                Code::Char(c) => {
                    guard(&mut a, fail);
                    a.bytes(&[0x66, 0x81, 0x3c, 0x57]);
                    a.bytes(&c.to_le_bytes());
                    a.jcc(NE, fail);
                    a.bytes(&[0xff, 0xc2]);
                }
                Code::Class(k) => {
                    guard(&mut a, fail);
                    load(&mut a);
                    reject(&mut a, &tables[k as usize], fail);
                    a.bytes(&[0xff, 0xc2]);
                }
                Code::Start => {
                    a.bytes(&[0x85, 0xd2]);
                    a.jcc(NE, fail);
                }
                Code::End => {
                    a.bytes(&[0x39, 0xf2]);
                    a.jcc(NE, fail);
                }
                Code::Save(n) => {
                    if n as usize >= SLOTS {
                        return None;
                    }
                    a.bytes(&[0x89, 0x51, (n * 4) as u8]);
                    if n % 2 == 1 {
                        a.bytes(&[0x41, 0x81, 0xc9]);
                        a.bytes(&(1u32 << (n / 2)).to_le_bytes());
                    }
                }
                Code::Match => a.bytes(&[0x44, 0x89, 0xc8, 0x0d, 0, 1, 0, 0, 0xc3]),
                Code::Jump(n) => a.jmp(labels[n as usize]),
                Code::Branch(x, y) => {
                    spend(&mut a, abort);
                    branch(&mut a, labels[x as usize], ret);
                    a.jmp(labels[y as usize]);
                }
                Code::Look(neg, n) => {
                    spend(&mut a, abort);
                    a.bytes(&[0x52]);
                    call(&mut a, labels[n as usize]);
                    a.bytes(&[0x5a, 0x85, 0xc0]);
                    a.jcc(NEG, ret);
                    a.jcc(if neg { NE } else { EQ }, fail);
                }
                Code::Boundary(want) => {
                    let right = a.label();
                    let check = a.label();
                    a.bytes(&[0x45, 0x31, 0xd2, 0x85, 0xd2]);
                    a.jcc(EQ, right);
                    a.bytes(&[0x0f, 0xb7, 0x44, 0x57, 0xfe]);
                    test(&mut a, &tables[word]);
                    a.bytes(&[0x41, 0x0f, 0x92, 0xc2]); // setb r10b
                    a.bind(right);
                    guard(&mut a, check);
                    load(&mut a);
                    test(&mut a, &tables[word]);
                    a.jcc(AE, check);
                    a.bytes(&[0x41, 0x83, 0xf2, 1]);
                    a.bind(check);
                    a.bytes(&[0x45, 0x85, 0xd2]);
                    a.jcc(if want { EQ } else { NE }, fail);
                }
                Code::Many(k, min, max) => {
                    if min > 0x40000000 {
                        return None;
                    }
                    let loop_ = a.label();
                    let stop = a.label();
                    // r10d = first admissible end. Limit esi to the maximum
                    // for the scan, restoring it before any outgoing edge.
                    a.bytes(&[0x44, 0x8d, 0x92]);
                    a.bytes(&min.to_le_bytes());
                    if max < 0x40000000 {
                        a.bytes(&[0x56, 0x8d, 0x82]);
                        a.bytes(&max.to_le_bytes());
                        a.bytes(&[0x39, 0xc6, 0x0f, 0x47, 0xf0]);
                    }
                    a.bind(loop_);
                    guard(&mut a, stop);
                    load(&mut a);
                    reject(&mut a, &tables[k as usize], stop);
                    a.bytes(&[0xff, 0xc2]);
                    a.jmp(loop_);
                    a.bind(stop);
                    if max < 0x40000000 {
                        a.bytes(&[0x5e]);
                    }
                    a.bytes(&[0x44, 0x39, 0xd2]);
                    a.jcc(BELOW, fail);
                    // Charge the scan as well as backtracking edges.
                    a.bytes(&[0x41, 0x29, 0xd0, 0x45, 0x01, 0xd0]);
                    a.jcc(NEG, abort);
                    // Backtracking cannot improve a terminal match, an end
                    // assertion or a required character outside this class.
                    let first = p.ops[pc + 1..]
                        .iter()
                        .find(|op| !matches!(op, Code::Save(_)))?;
                    if min == max
                        || matches!(first, Code::Match | Code::End)
                        || matches!(first,Code::Char(c) if !p.accepts(re,k,*c))
                    {
                        continue;
                    }
                    let again = a.label();
                    let tail = labels[pc + 1];
                    a.bind(again);
                    a.bytes(&[0x44, 0x39, 0xd2]);
                    a.jcc(EQ, tail);
                    spend(&mut a, abort);
                    a.bytes(&[0x41, 0x52, 0x52, 0x41, 0x51]);
                    call(&mut a, tail);
                    a.bytes(&[0x41, 0x59, 0x5a, 0x41, 0x5a, 0x85, 0xc0]);
                    a.jcc(NE, ret);
                    a.bytes(&[0xff, 0xca]);
                    a.jmp(again);
                }
            }
        }
        #[cfg(lumen_arm64)]
        let bytes = a.finish()?;
        #[cfg(lumen_x64)]
        let bytes = a.finish(&mut [], &mut []);
        // SAFETY: allocate from this complete instruction buffer, never
        // modify the executable mapping, retain all embedded table owners.
        let mem = unsafe { sys::alloc_exec(bytes.as_ptr(), bytes.len()) };
        if mem.is_null() {
            return None;
        }
        Some(Self {
            prefix,
            mem,
            len: bytes.len(),
            _tables: tables,
        })
    }

    pub(super) fn find(
        &self,
        s: &[u16],
        start: usize,
        caps: &mut Slots,
        groups: usize,
    ) -> Option<bool> {
        if start > s.len() {
            return Some(false);
        }
        if s.len() >= 1 << 30 {
            return None;
        }
        let start = if let Some((a, b)) = self.prefix {
            start + candidate(&s[start..], a, b)
        } else {
            start
        };
        // SAFETY: every unit load is bounds checked against esi. Group
        // stores use checked static offsets into Slots. All call edges go
        // forward, with depth bounded by the lowered program size.
        #[cfg(lumen_arm64)]
        let run: unsafe extern "C" fn(*const u16, u32, u32, *mut u32) -> i32 =
            unsafe { std::mem::transmute(self.mem) };
        #[cfg(lumen_x64)]
        let run: unsafe extern "sysv64" fn(*const u16, u32, u32, *mut u32) -> i32 =
            unsafe { std::mem::transmute(self.mem) };
        let mask = unsafe { run(s.as_ptr(), s.len() as u32, start as u32, caps.as_mut_ptr()) };
        if mask < 0 {
            return None;
        }
        if mask == 0 {
            return Some(false);
        }
        if mask & ((2 << groups) - 1) != (2 << groups) - 1 {
            for n in 1..=groups {
                if mask & (1 << n) == 0 {
                    caps[n * 2] = UNSET;
                    caps[n * 2 + 1] = UNSET;
                }
            }
        }
        Some(true)
    }
}
