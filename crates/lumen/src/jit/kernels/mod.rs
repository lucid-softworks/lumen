//! Shared plans and checked runtime kernels. The two template assemblers
//! only marshal arguments and resume at a bytecode boundary.
#[cfg(lumen_arm64)]
use super::asm::Asm;
use super::sys;
#[cfg(lumen_x64)]
use super::x64::{background::Source, Asm};
use crate::bytecode::{Chunk, Op, UpdKind};

// Match the private register convention of generated calls, including
// when the host's C ABI differs (Windows x64).
#[cfg(lumen_x64)]
macro_rules! kernel {
    ($vis:vis unsafe fn $($body:tt)*) => { $vis unsafe extern "sysv64" fn $($body)* };
}
#[cfg(lumen_arm64)]
macro_rules! kernel {
    ($vis:vis unsafe fn $($body:tt)*) => { $vis unsafe extern "C" fn $($body)* };
}
pub(crate) use kernel;
pub(crate) mod arguments;
#[cfg(lumen_arm64)]
pub(super) mod arrays;
pub(crate) mod bigint_loop;
pub(crate) mod graph;
#[cfg(lumen_arm64)]
pub(crate) mod integer;
pub(in crate::jit) mod math_expr;
pub(in crate::jit) mod pair;
pub(in crate::jit) mod range_fill;
pub(in crate::jit) fn mutation_loop(
    a: &mut Asm,
    source: &Source<'_>,
    head: usize,
    jump: usize,
) -> bool {
    let ops = &source.jit_ops()[head..jump];
    if !crate::bytecode::array_mutation::candidate(ops) {
        return false;
    }
    call_loop(
        a,
        crate::bytecode::array_mutation::run as *const () as usize,
        head as u64,
        jump as u32,
    );
    true
}
pub(in crate::jit) mod search;
pub(in crate::jit) mod reductions;
pub(crate) mod trace;

#[cfg(lumen_arm64)]
pub(super) struct Source<'a>(pub(super) &'a Chunk);
#[cfg(lumen_arm64)]
impl std::ops::Deref for Source<'_> {
    type Target = Chunk;
    fn deref(&self) -> &Chunk {
        self.0
    }
}
#[cfg(lumen_arm64)]
#[derive(Default)]
struct Site {
    length: bool,
    guard: Option<Guard>,
}
#[cfg(lumen_arm64)]
struct Guard {
    argc: u16,
    check_this: bool,
    env: usize,
    expected: usize,
    frame_slots: (usize, usize),
}
#[cfg(lumen_arm64)]
impl Source<'_> {
    fn site(&self, pc: usize) -> Site {
        let mut site = Site::default();
        match self.jit_ops()[pc] {
            Op::GetPropLocal(_, n, _) | Op::GetProp(n, _) => {
                site.length = self.jit_name(n) == "length"
            }
            Op::InlineGuard(t, _) if !self.inline_closure_target(t) => {
                let target = self.jit_inline_target(t);
                site.guard = Some(Guard {
                    argc: target.argc,
                    check_this: target.check_this,
                    env: target.expected_env,
                    expected: target.expected,
                    frame_slots: self.inline_slots(t),
                });
            }
            _ => {}
        }
        site
    }
    fn constant(&self, k: u32) -> Option<(u64, u64)> {
        self.jit_const_copyable(k).then(|| self.jit_const_bits(k))
    }
}
#[cfg(lumen_x64)]
fn call_loop(a: &mut Asm, entry: usize, args: u64, end: u32) {
    a.bytes(&[0x4c, 0x89, 0xe7]); // rdi = ctx
    if let Ok(short) = u32::try_from(args) {
        a.bytes(&[0xbe]);
        a.bytes(&short.to_le_bytes());
    } else {
        a.bytes(&[0x48, 0xbe]);
        a.bytes(&args.to_le_bytes());
    }
    a.bytes(&[0xba]);
    a.bytes(&end.to_le_bytes());
    a.bytes(&[0x48, 0xb8]);
    a.bytes(&entry.to_le_bytes());
    a.bytes(&[0xff, 0xd0]);
}
#[cfg(lumen_arm64)]
fn call_loop(a: &mut Asm, entry: usize, args: u64, end: u32) {
    a.mov(0, 19);
    a.mov_imm64(1, args);
    a.mov_imm64(2, end.into());
    a.mov_imm64(16, entry as u64);
    a.blr(16);
}
