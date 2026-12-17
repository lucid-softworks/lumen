//! Prove the bit width of an entire straight-line loop before running it.
//! Each operation gets a private register. Only the loop-carried value
//! needs to be copied at the backedge. No allocations in the inner loop.
use super::{JsBigInt, Op, Value};

const REGS: usize = 16;
type Instruction = (Op, usize, usize, usize);
type Inputs = [Option<JsBigInt>; REGS];

fn unsigned(value: Value) -> Option<JsBigInt> {
    let Value::BigInt(n) = value else { return None };
    (!n.is_negative() && n.bit_len() <= 2048).then_some(n)
}

struct Program<'a> {
    code: &'a [Instruction],
    inputs: &'a Inputs,
    stores: &'a [(u16, usize)],
    dst: usize,
    src: usize,
    count: u32,
}

impl Program<'_> {
    fn execute(&self, locals: &mut [Value]) -> Option<()> {
        let mut bits = [0usize; REGS];
        for (n, input) in self.inputs.iter().enumerate() {
            if let Some(x) = input {
                bits[n] = x.bit_len();
            }
        }
        // Widen the carried input to a whole limb. The bound must be
        // inductive: a stored value can never need more bits on reentry.
        bits[self.dst] = bits[self.dst].max(1).next_multiple_of(64);
        let mut multiplicand = 0;
        let mut aligned = true;
        for &(op, l, r, d) in self.code {
            let (a, b) = (bits[l], bits[r]);
            bits[d] = match op {
                Op::Mul => {
                    multiplicand = multiplicand.max(a).max(b);
                    a + b
                }
                Op::Add => a.max(b) + 1,
                Op::BitAnd => a.min(b),
                Op::BitXor | Op::BitOr => a.max(b),
                Op::Shr | Op::Shl if r != self.dst => {
                    let shift = usize::try_from(self.inputs[r].as_ref()?.to_i128()?).ok()?;
                    if shift >= 2048 {
                        return None;
                    }
                    aligned &= shift % 64 == 0;
                    if matches!(op, Op::Shl) {
                        a + shift
                    } else {
                        a.saturating_sub(shift)
                    }
                }
                _ => return None,
            };
        }
        if bits[self.src] > bits[self.dst] {
            return None;
        }
        let width = *bits.iter().max()?;
        if width <= 128 {
            return self.small(locals);
        }
        if !aligned {
            return None;
        }
        // Every multiplication reads at most the low half of each input.
        match width.max(2 * multiplicand) {
            0..=256 => self.wide::<4>(locals),
            257..=512 => self.wide::<8>(locals),
            513..=1024 => self.wide::<16>(locals),
            1025..=2048 => self.wide::<32>(locals),
            _ => return None,
        }
        Some(())
    }

    fn small(&self, locals: &mut [Value]) -> Option<()> {
        let mut regs = [0u128; REGS];
        for (reg, input) in regs.iter_mut().zip(self.inputs) {
            if let Some(x) = input {
                *reg = x.to_i128_wrapping() as u128;
            }
        }
        for step in 0..self.count {
            for &(op, l, r, d) in self.code {
                let (a, b) = (regs[l], regs[r]);
                regs[d] = match op {
                    Op::Mul => a * b,
                    Op::Add => a + b,
                    Op::BitAnd => a & b,
                    Op::BitOr => a | b,
                    Op::BitXor => a ^ b,
                    Op::Shr => a.checked_shr(b as u32).unwrap_or(0),
                    Op::Shl => a << b,
                    _ => return None,
                };
            }
            if step + 1 < self.count {
                regs[self.dst] = regs[self.src];
            }
        }
        for &(s, r) in self.stores {
            let n = regs[r];
            locals[s as usize] =
                Value::BigInt(JsBigInt::from_digits(&[n as u64, (n >> 64) as u64]));
        }
        Some(())
    }

    fn wide<const N: usize>(&self, locals: &mut [Value]) {
        #[cfg(lumen_x64)]
        let adx = N >= 16 && is_x86_feature_detected!("bmi2") && is_x86_feature_detected!("adx");
        let mut regs = [[0u64; N]; REGS];
        for (reg, input) in regs.iter_mut().zip(self.inputs) {
            if let Some(x) = input {
                let digits = x.unsigned_digits().unwrap();
                reg[..digits.len()].copy_from_slice(digits);
            }
        }
        for step in 0..self.count {
            for &(op, l, r, d) in self.code {
                let (args, result) = regs.split_at_mut(d);
                let (a, b, out) = (&args[l], &args[r], &mut result[0]);
                match op {
                    #[cfg(lumen_x64)]
                    Op::Mul if adx => {
                        // SAFETY: both CPU features were checked before loop entry.
                        unsafe { multiply_adx(a, b, out) };
                    }
                    Op::Mul => {
                        out.fill(0);
                        for i in 0..N / 2 {
                            let mut carry = 0u128;
                            for j in 0..N / 2 {
                                let t = a[i] as u128 * b[j] as u128 + out[i + j] as u128 + carry;
                                out[i + j] = t as u64;
                                carry = t >> 64;
                            }
                            out[i + N / 2] = carry as u64;
                        }
                    }
                    Op::Add => {
                        let mut carry = 0u128;
                        for j in 0..N {
                            let t = a[j] as u128 + b[j] as u128 + carry;
                            out[j] = t as u64;
                            carry = t >> 64;
                        }
                    }
                    Op::BitAnd => {
                        for j in 0..N {
                            out[j] = a[j] & b[j];
                        }
                    }
                    Op::BitOr => {
                        for j in 0..N {
                            out[j] = a[j] | b[j];
                        }
                    }
                    Op::BitXor => {
                        for j in 0..N {
                            out[j] = a[j] ^ b[j];
                        }
                    }
                    Op::Shr | Op::Shl => {
                        let k = (b[0] as usize / 64).min(N);
                        if matches!(op, Op::Shr) {
                            out[..N - k].copy_from_slice(&a[k..]);
                            out[N - k..].fill(0);
                        } else {
                            out[k..].copy_from_slice(&a[..N - k]);
                            out[..k].fill(0);
                        }
                    }
                    _ => unreachable!(),
                }
            }
            if step + 1 < self.count {
                regs[self.dst] = regs[self.src];
            }
        }
        for &(s, r) in self.stores {
            locals[s as usize] = Value::BigInt(JsBigInt::from_digits(&regs[r]));
        }
    }
}

pub(super) fn run(
    body: &[Op],
    locals: &mut [Value],
    counter: u16,
    count: u32,
    resolve: impl Fn(Op) -> Option<Value>,
) -> Option<()> {
    if count > 1 << 16 || body.len() > REGS * 3 {
        return None;
    }
    let mut regs: Inputs = Default::default();
    let mut code = [(Op::Add, 0, 0, 0); REGS];
    let mut inputs = [None; REGS];
    let mut stores = [(0, 0); REGS];
    let mut stack = [0; REGS];
    let (mut next, mut pc, mut depth, mut written) = (0, 0, 0usize, 0);
    let mut tdz = None;
    for &op in body {
        let reg = match op {
            Op::Tdz(s) if tdz.is_none() && s != counter && !inputs.contains(&Some(s)) => {
                tdz = Some(s);
                continue;
            }
            Op::StoreLocal(s) if s != counter && tdz.is_none_or(|t| t == s) => {
                tdz = None;
                depth = depth.checked_sub(1)?;
                *stores.get_mut(written)? = (s, stack[depth]);
                written += 1;
                continue;
            }
            Op::LoadLocal(s) if s != counter && tdz != Some(s) => {
                if let Some(&(_, r)) = stores[..written].iter().rev().find(|&&(t, _)| t == s) {
                    r
                } else if let Some(r) = inputs.iter().position(|&t| t == Some(s)) {
                    r
                } else {
                    *regs.get_mut(next)? = Some(unsigned(locals[s as usize].clone())?);
                    inputs[next] = Some(s);
                    next += 1;
                    next - 1
                }
            }
            Op::Const(_) | Op::LoadName(..) => {
                *regs.get_mut(next)? = Some(unsigned(resolve(op)?)?);
                next += 1;
                next - 1
            }
            Op::Mul | Op::BitAnd | Op::BitOr | Op::BitXor | Op::Shl | Op::Shr | Op::Add
                if next < REGS =>
            {
                depth = depth.checked_sub(2)?;
                code[pc] = (op, stack[depth], stack[depth + 1], next);
                pc += 1;
                next += 1;
                next - 1
            }
            _ => return None,
        };
        *stack.get_mut(depth)? = reg;
        depth += 1;
    }
    if depth != 0 || tdz.is_some() || pc == 0 {
        return None;
    }
    // Accept one carried dependency. Multiple backedge copies could alias.
    let mut carried = None;
    for &(s, r) in &stores[..written] {
        if let Some(dst) = inputs.iter().position(|&t| t == Some(s)) {
            if carried.is_some_and(|(d, _)| d != dst) {
                return None;
            }
            carried = Some((dst, r));
        }
    }
    let (dst, src) = carried?;
    Program {
        code: &code[..pc],
        inputs: &regs,
        stores: &stores[..written],
        dst,
        src,
        count,
    }
    .execute(locals)
}

// Add one row of partial products at a time, using independent carry
// chains for the high halves (CF) and the previous row (OF). MULX leaves
// both flags intact. Each row writes exactly N/2 + 1 limbs starting at i.
#[cfg(lumen_x64)]
#[target_feature(enable = "bmi2,adx")]
unsafe fn multiply_adx<const N: usize>(a: &[u64; N], b: &[u64; N], out: &mut [u64; N]) {
    out.fill(0);
    for i in 0..N / 2 {
        // SAFETY: b holds at least N/2 limbs, i + N/2 < N and the exclusive
        // output never aliases either input. XOR clears both carry flags.
        unsafe {
            std::arch::asm!(
                "xor {zero:e}, {zero:e}",
                "mov {carry}, {zero}",
                ".set offset_limb, 0",
                ".rept {words}",
                "mulx {hi}, {lo}, qword ptr [{rhs} + offset_limb]",
                "adcx {lo}, {carry}",
                "adox {lo}, qword ptr [{dst} + offset_limb]",
                "mov qword ptr [{dst} + offset_limb], {lo}",
                "mov {carry}, {hi}",
                ".set offset_limb, offset_limb + 8",
                ".endr",
                "adcx {carry}, {zero}",
                "adox {carry}, {zero}",
                "mov qword ptr [{dst} + offset_limb], {carry}",
                words=const N/2, rhs=in(reg) b.as_ptr(), dst=in(reg) out.as_mut_ptr().add(i),
                in("rdx") a[i], zero=out(reg) _, carry=out(reg) _, hi=out(reg) _, lo=out(reg) _,
                options(nostack),
            );
        }
    }
}

#[cfg(lumen_x64)]
#[test]
fn dual_carry_products_match_arbitrary_precision() {
    if !is_x86_feature_detected!("bmi2") || !is_x86_feature_detected!("adx") {
        return;
    }
    fn check<const N: usize>() {
        let mut seed = 17u64;
        let mut next = || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            seed
        };
        for round in 0..128 {
            let mut a = [0; N];
            let mut b = [0; N];
            for j in 0..N / 2 {
                a[j] = if round < 2 { u64::MAX } else { next() };
                b[j] = match round {
                    0 => u64::MAX,
                    1 => 0,
                    _ => next(),
                };
            }
            let mut out = [u64::MAX; N];
            // SAFETY: the test checks both features above.
            unsafe { multiply_adx(&a, &b, &mut out) };
            assert_eq!(
                JsBigInt::from_digits(&out),
                JsBigInt::from_digits(&a).mul(&JsBigInt::from_digits(&b))
            );
        }
    }
    check::<16>();
    check::<32>();
}
