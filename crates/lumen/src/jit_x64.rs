//! Native x86-64 template backend for macOS, Linux and Windows.
use super::kernels::{arguments, bigint_loop, range_fill, search, trace};
#[path = "jit/x64/background.rs"]
pub(crate) mod background;
use crate::jit_ir::liveness::LastUses;
use background::Source;
#[path = "jit/x64/array_loop.rs"]
pub(super) mod array_loop;
#[path = "jit/x64/call_sites.rs"]
mod call_sites;
#[path = "jit/x64/closure_read.rs"]
mod closure_read;
#[path = "jit/x64/direct.rs"]
mod direct;
pub(crate) use direct::forward_call;
#[path = "jit/x64/elements.rs"]
mod elements;
#[path = "jit/x64/fast_paths.rs"]
mod fast_paths;
#[path = "jit/x64/field_copy.rs"]
mod field_copy;
#[path = "jit/x64/field_math.rs"]
mod field_math;
#[path = "jit/x64/getter.rs"]
mod getter;
#[path = "jit/x64/math_expr.rs"]
mod math_expr;
#[path = "jit/x64/names.rs"]
mod names;
#[path = "jit/x64/numeric_call.rs"]
mod numeric_call;
#[path = "jit/x64/numeric_expr.rs"]
mod numeric_expr;
#[path = "jit/x64/numeric_loop.rs"]
mod numeric_loop;
#[path = "jit/x64/numeric_store.rs"]
mod numeric_store;
#[path = "jit/x64/predicates.rs"]
mod predicates;
#[path = "jit/x64/scalar.rs"]
mod scalar;
#[path = "jit/x64/scalar_builtin.rs"]
mod scalar_builtin;
#[path = "jit/x64/ssa.rs"]
mod ssa;
#[path = "jit/x64/string_call.rs"]
mod string_call;
#[path = "jit/x64/switch.rs"]
mod switch;
#[path = "jit/x64/typed.rs"]
mod typed;

use super::{
    sys, JitCode, COND_PEEK_TRUTHY, COND_POP_TRUTHY, H_ADD_STRINGS, H_CALL, H_CALL_HIT, H_COND,
    H_EXEC, H_GET_PROP, H_INLINE_CLOSURE, H_NEW, H_POP_HANDLER, H_PUSH_HANDLER, H_RETURN,
    H_SET_PROP, H_TERMINATE, H_UNWIND, JIT_CTX_INTERRUPT_OFF,
};
use crate::bytecode::{Chunk, Op, UpdKind};
use std::{cell::RefCell, rc::Rc};

#[derive(Clone, Copy)]
enum PropRecv {
    This,
    Slot(u16),
    StackStore,
    StackAppend,
    StackMethod {
        string_proto: Option<i32>,
        array: bool,
    },
}

pub(crate) struct Asm {
    pub(super) code: Vec<u8>,
    labels: Vec<Option<usize>>,
    patches: Vec<(usize, usize)>,
}

impl Asm {
    pub(crate) fn new() -> Self {
        Self {
            code: Vec::new(),
            labels: Vec::new(),
            patches: Vec::new(),
        }
    }
    pub(crate) fn label(&mut self) -> usize {
        self.labels.push(None);
        self.labels.len() - 1
    }
    pub(crate) fn bind(&mut self, label: usize) {
        self.labels[label] = Some(self.code.len());
    }
    pub(crate) fn bytes(&mut self, bytes: &[u8]) {
        self.code.extend_from_slice(bytes);
    }
    pub(crate) fn rel32(&mut self, label: usize) {
        self.patches.push((self.code.len(), label));
        self.code.extend_from_slice(&[0; 4]);
    }
    pub(crate) fn jmp(&mut self, label: usize) {
        self.code.push(0xe9);
        self.rel32(label);
    }
    pub(crate) fn jcc(&mut self, cc: u8, label: usize) {
        self.bytes(&[0x0f, cc]);
        self.rel32(label);
    }
    #[cfg(not(target_os = "windows"))]
    fn call_helper_pair(&mut self, helper: usize, imm: u32) {
        // rdi=ctx(r12), esi=imm, rdx=sp(r13); call [helpers(r14)+index*8].
        self.bytes(&[0x4c, 0x89, 0xe7, 0xbe]);
        self.bytes(&imm.to_le_bytes());
        self.bytes(&[0x4c, 0x89, 0xea, 0x41, 0xff, 0x96]);
        self.bytes(&((helper * 8) as i32).to_le_bytes());
    }
    #[cfg(not(target_os = "windows"))]
    fn call_helper_ptr(&mut self, helper: usize, imm: u32) {
        self.call_helper_pair(helper, imm);
    }
    #[cfg(target_os = "windows")]
    fn call_helper_pair(&mut self, helper: usize, imm: u32) {
        // Win64 returns the 16-byte SpFlag through a hidden pointer. Reserve the mandatory
        // 32-byte shadow area plus the result, preserving 16-byte alignment around the call.
        self.bytes(&[0x48, 0x83, 0xec, 0x30]); // sub rsp,48
        self.bytes(&[0x48, 0x8d, 0x4c, 0x24, 0x20]); // rcx=&result
        self.bytes(&[0x4c, 0x89, 0xe2, 0x41, 0xb8]); // rdx=ctx; r8d=imm
        self.bytes(&imm.to_le_bytes());
        self.bytes(&[0x4d, 0x89, 0xe9, 0x41, 0xff, 0x96]); // r9=sp; call helper
        self.bytes(&((helper * 8) as i32).to_le_bytes());
        self.bytes(&[
            0x48, 0x8b, 0x44, 0x24, 0x20, // rax=result.sp
            0x48, 0x8b, 0x54, 0x24, 0x28, // rdx=result.flag
            0x48, 0x83, 0xc4, 0x30, // add rsp,48
        ]);
    }
    #[cfg(target_os = "windows")]
    fn call_helper_ptr(&mut self, helper: usize, imm: u32) {
        self.bytes(&[0x48, 0x83, 0xec, 0x20]); // Win64 shadow space
        self.bytes(&[0x4c, 0x89, 0xe1, 0xba]); // rcx=ctx; edx=imm
        self.bytes(&imm.to_le_bytes());
        self.bytes(&[0x4d, 0x89, 0xe8, 0x41, 0xff, 0x96]); // r8=sp; call helper
        self.bytes(&((helper * 8) as i32).to_le_bytes());
        self.bytes(&[0x48, 0x83, 0xc4, 0x20]);
    }
    /// A stack or frame access with a ModRM byte in disp32 form. These
    /// bases have no SIB and the common small offsets fit a signed byte.
    pub(crate) fn mem(&mut self, op: &[u8], modrm: u8, disp: i32) {
        self.bytes(op);
        if let Ok(d) = i8::try_from(disp) {
            self.bytes(&[modrm - 0x40, d as u8]);
        } else {
            self.code.push(modrm);
            self.bytes(&disp.to_le_bytes());
        }
    }
    // Entries has a usize length, then a repr(C, u8) storage tag.
    // The payload at tag+8 holds inline elements or the backing Vec.
    fn entries(&mut self, layout: &crate::value::JitLayout, tag: i32, base: u8, dst: u8) {
        let inline = self.label();
        let done = self.label();
        self.mem(&[0x41, 0x80], 0xb8 | base, tag);
        self.bytes(&[0]);
        self.jcc(0x84, inline);
        let rm = 0x80 | dst << 3 | base;
        let rex = if dst == 0 { 0x49 } else { 0x4d };
        self.mem(&[rex, 0x8b], rm, tag + 8 + layout.vec_ptr_off as i32);
        self.jmp(done);
        self.bind(inline);
        self.mem(&[rex, 0x8d], rm, tag + 8);
        self.bind(done);
    }

    // rax is an entry offset. Add the base without clobbering other
    // registers, including the pinned receiver in r10.
    fn add_entries(&mut self, layout: &crate::value::JitLayout, tag: i32) {
        let inline = self.label();
        let done = self.label();
        self.mem(&[0x41, 0x80], 0xbb, tag);
        self.bytes(&[0]);
        self.jcc(0x84, inline);
        self.mem(&[0x49, 0x03], 0x83, tag + 8 + layout.vec_ptr_off as i32);
        self.jmp(done);
        self.bind(inline);
        self.bytes(&[0x49, 0x8d, 0x84, 0x03]);
        self.bytes(&(tag + 8).to_le_bytes());
        self.bind(done);
    }

    // Adjacent ic_plain and Exotic bytes let an ordinary receiver
    // pass both guards with one unaligned compare. The layout probe
    // supplies the live tag and verifies adjacency before use.
    fn ordinary(&mut self, base: u8, plain: i32, exotic: i32, tag: u8, miss: usize) {
        if plain + 1 == exotic {
            self.mem(&[0x66, 0x41, 0x81], 0xb8 | base, plain);
            self.bytes(&[1, tag]);
            self.jcc(0x85, miss);
        } else {
            self.mem(&[0x41, 0x80], 0xb8 | base, exotic);
            self.bytes(&[tag]);
            self.jcc(0x85, miss);
            self.mem(&[0x41, 0x80], 0xb8 | base, plain);
            self.bytes(&[0]);
            self.jcc(0x84, miss);
        }
    }
    fn cmp_byte_r13(&mut self, disp: i32, imm: u8) {
        self.mem(&[0x41, 0x80], 0xbd, disp);
        self.code.push(imm);
    }
    fn cmp_qword_r13_rax(&mut self, disp: i32) {
        self.mem(&[0x49, 0x39], 0x85, disp);
    }
    fn load_byte_r13(&mut self, disp: i32) {
        self.mem(&[0x41, 0x0f, 0xb6], 0x85, disp);
    }
    fn load_byte_r15(&mut self, disp: i32) {
        self.mem(&[0x41, 0x0f, 0xb6], 0x87, disp);
    }
    fn load_pair_r13(&mut self, disp: i32) {
        self.mem(&[0x49, 0x8b], 0x85, disp);
        self.mem(&[0x49, 0x8b], 0x95, disp + 8);
    }
    fn load_pair_r15(&mut self, disp: i32) {
        self.mem(&[0x49, 0x8b], 0x87, disp);
        self.mem(&[0x49, 0x8b], 0x97, disp + 8);
    }
    fn store_pair_r13(&mut self, disp: i32) {
        self.mem(&[0x49, 0x89], 0x85, disp);
        self.mem(&[0x49, 0x89], 0x95, disp + 8);
    }
    fn store_pair_r15(&mut self, disp: i32) {
        self.mem(&[0x49, 0x89], 0x87, disp);
        self.mem(&[0x49, 0x89], 0x97, disp + 8);
    }
    pub(super) fn add_sp(&mut self, amount: i8) {
        self.bytes(&[
            0x49,
            0x83,
            if amount >= 0 { 0xc5 } else { 0xed },
            amount.unsigned_abs(),
        ]);
    }
    fn mov_pair_imm(&mut self, lo: u64, hi: u64) {
        self.bytes(&[0x48, 0xb8]);
        self.bytes(&lo.to_le_bytes());
        self.bytes(&[0x48, 0xba]);
        self.bytes(&hi.to_le_bytes());
    }
    fn inc_strong_rdx(&mut self, disp: i32) {
        self.mem(&[0x48, 0xff], 0x82, disp);
    }
    fn guard_dec_strong_rdx(&mut self, disp: i32, slow: usize) {
        self.mem(&[0x48, 0x83], 0xba, disp); // cmp [rdx+strong],1
        self.bytes(&[1]);
        self.jcc(0x86, slow); // last reference needs the real destructor
        self.mem(&[0x48, 0xff], 0x8a, disp);
    }
    fn numeric_compare(&mut self, setcc: u8, reject_unordered: bool) {
        // xmm0=lhs.payload, xmm1=rhs.payload; ucomisd supplies ordered scalar flags.
        self.bytes(&[0xf2, 0x41, 0x0f, 0x10, 0x85]);
        self.bytes(&(-24i32).to_le_bytes());
        self.bytes(&[0xf2, 0x41, 0x0f, 0x10, 0x8d]);
        self.bytes(&(-8i32).to_le_bytes());
        self.bytes(&[0x66, 0x0f, 0x2e, 0xc1, 0x0f, setcc, 0xc0]); // setcc al
        if reject_unordered {
            self.bytes(&[0x0f, 0x9b, 0xc2, 0x20, 0xd0]); // setnp dl; and al,dl
        } else if setcc == 0x95 {
            self.bytes(&[0x0f, 0x9a, 0xc2, 0x08, 0xd0]); // setp dl; or al,dl (NaN !=)
        }
        self.commit_comparison();
    }

    fn commit_comparison(&mut self) {
        self.bytes(&[
            0x0f, 0xb6, 0xc0, // movzx eax,al
            0xc1, 0xe0, 0x08, // shl eax,8 (Bool payload)
            0x83, 0xc8, 0x03, // or eax,3 (Bool tag)
            0x31, 0xd2, // xor edx,edx
        ]);
        self.store_pair_r13(-32);
        self.add_sp(-16);
    }
    /// Truncate a finite Number to i64, then use its low 32 bits for ToInt32/ToUint32.
    /// cvttsd2si returns i64::MIN on overflow/NaN; that sentinel takes the checked path.
    /// This also conservatively sends the exactly representable -2^63 to the helper.
    fn to_int32(&mut self, disp: i32, rhs: bool, slow: usize) {
        self.bytes(&[0xf2, 0x49, 0x0f, 0x2c, if rhs { 0x8d } else { 0x85 }]); // cvttsd2si rax/rcx,[r13+disp]
        self.bytes(&disp.to_le_bytes());
        // Subtracting one overflows only for the indefinite sentinel.
        self.bytes(&[0x48, 0x83, if rhs { 0xf9 } else { 0xf8 }, 1]);
        self.jcc(0x80, slow);
    }
    /// Shared secondary entry for mixed primitive operands. Read both
    /// without mutating the stack. Fall back before observable coercion.
    fn primitive_pair(&mut self) {
        let miss = self.label();
        for (offset, reg) in [(-32, 0u8), (-16, 1u8)] {
            let number = self.label();
            let ready = self.label();
            self.cmp_byte_r13(offset, 4);
            self.jcc(0x84, number);
            self.jcc(0x87, miss);
            // Undefined and null truncate to zero. A Boolean carries its
            // exact 0/1 payload in byte one. Empty isn't a JS value.
            self.bytes(&[0x31, 0xc0 | reg << 3 | reg]);
            self.cmp_byte_r13(offset, 0);
            self.jcc(0x84, ready);
            self.cmp_byte_r13(offset, 2);
            self.jcc(0x84, ready);
            self.jcc(0x82, miss);
            self.bytes(&[0x41, 0x0f, 0xb6, 0x45 | reg << 3, (offset + 1) as u8]);
            self.jmp(ready);
            self.bind(number);
            self.to_int32(offset + 8, reg == 1, miss);
            self.bind(ready);
        }
        self.bytes(&[0xf8, 0xc3]); // clc; ret
        self.bind(miss);
        self.bytes(&[0xf9, 0xc3]); // stc; ret
    }
    fn numeric_bitop(&mut self, op: &Op, slow: usize, convert: usize) -> usize {
        self.cmp_byte_r13(-32, 4);
        self.jcc(0x85, convert);
        self.cmp_byte_r13(-16, 4);
        self.jcc(0x85, convert);
        self.to_int32(-24, false, slow);
        self.to_int32(-8, true, slow);
        let apply = self.label();
        self.bind(apply);
        self.bitop_result(op, 0);
        self.bytes(&[0xb8, 4, 0, 0, 0, 0x31, 0xd2]);
        self.store_pair_r13(-32);
        self.bytes(&[0xf2, 0x41, 0x0f, 0x11, 0x85]);
        self.bytes(&(-24i32).to_le_bytes());
        self.add_sp(-16);
        apply
    }
    /// Truncate both doubles before touching the destination. Invalid
    /// conversions (including the ambiguous -2^63) resume ordinary JS.
    /// Clobbers rax, rcx and r11. Keep r10 live for call fallback.
    fn checked_bitop(&mut self, op: &Op, lhs: u8, rhs: u8, dst: u8, slow: usize) {
        self.bytes(&[0x49, 0xbb]);
        self.bytes(&i64::MIN.to_le_bytes());
        for (reg, src) in [(0, lhs), (1, rhs)] {
            self.bytes(&[0xf2, 0x48, 0x0f, 0x2c, 0xc0 | reg << 3 | src]);
            self.bytes(&[0x4c, 0x39, 0xd8 | reg]);
            self.jcc(0x84, slow);
        }
        self.bitop_result(op, dst);
    }
    fn bitop_result(&mut self, op: &Op, dst: u8) {
        self.bitop_integer(op);
        self.bitop_double(op, dst);
    }
    fn bitop_integer(&mut self, op: &Op) {
        match op {
            Op::BitAnd => self.bytes(&[0x21, 0xc8]),
            Op::BitOr => self.bytes(&[0x09, 0xc8]),
            Op::BitXor => self.bytes(&[0x31, 0xc8]),
            Op::Shl => self.bytes(&[0xd3, 0xe0]),
            Op::Shr => self.bytes(&[0xd3, 0xf8]),
            Op::UShr => self.bytes(&[0xd3, 0xe8]),
            _ => unreachable!(),
        }
    }
    fn bitop_double(&mut self, op: &Op, dst: u8) {
        if matches!(op, Op::UShr) {
            // The 32-bit shift zero-extends eax, so the 64-bit signed conversion is uint32.
            self.bytes(&[0xf2, 0x48, 0x0f, 0x2a, 0xc0 | dst << 3]);
        } else {
            self.bytes(&[0xf2, 0x0f, 0x2a, 0xc0 | dst << 3]);
        }
    }
    /// Leave a truthiness flag in rdx. A string is falsy exactly when its byte length is zero.
    /// Final drops and possible HTMLDDA values stay with the helper.
    fn truthy(&mut self, pop: bool, layout: &crate::value::JitLayout) {
        let boolean = self.label();
        let number = self.label();
        let falsy = self.label();
        let commit = self.label();
        let slow = self.label();
        let done = self.label();
        self.load_byte_r13(-16);
        self.bytes(&[0x83, 0xf8, 3]);
        self.jcc(0x84, boolean);
        self.bytes(&[0x83, 0xf8, 4]);
        self.jcc(0x84, number);
        self.bytes(&[0x83, 0xf8, 2]);
        self.jcc(0x86, falsy);
        if let Some([body, _, plain, .., strong]) = prop_probe_offsets(layout) {
            let other = self.label();
            self.bytes(&[0x3c, 6]);
            self.jcc(0x85, other);
            self.bytes(&[0x49, 0x8b, 0x55, 0xf8]); // rdx=LStr header
            if pop {
                self.guard_dec_strong_rdx(strong, slow);
            }
            self.mem(&[0x83], 0xba, crate::lstr::LEN_OFF as i32);
            self.bytes(&[0, 0x0f, 0x95, 0xc2, 0x0f, 0xb6, 0xd2]);
            self.jmp(commit);
            self.bind(other);
            // An ordinary object is truthy. Host HTMLDDA objects clear ic_plain.
            self.bytes(&[0x83, 0xf8, 8]);
            self.jcc(0x85, slow);
            self.bytes(&[0x49, 0x8b, 0x55, 0xf8, 0x80, 0xba]);
            self.bytes(&(body + plain).to_le_bytes());
            self.bytes(&[0]);
            self.jcc(0x84, slow);
            if pop {
                self.guard_dec_strong_rdx(strong, slow);
            }
            self.bytes(&[0xba, 1, 0, 0, 0]);
            self.jmp(commit);
        } else {
            self.jmp(slow);
        }
        self.bind(boolean);
        self.load_byte_r13(-15); // Bool payload is the byte following its tag.
        self.bytes(&[0x89, 0xc2]); // edx=eax
        self.jmp(commit);
        self.bind(number);
        self.bytes(&[0xf2, 0x41, 0x0f, 0x10, 0x85]);
        self.bytes(&(-8i32).to_le_bytes()); // xmm0=number
        self.bytes(&[
            0x66, 0x0f, 0xef, 0xc9, // pxor xmm1,xmm1
            0x66, 0x0f, 0x2e, 0xc1, // ucomisd xmm0,xmm1
            0x0f, 0x95, 0xc2, // setne dl (both zero and NaN have ZF=1)
            0x0f, 0xb6, 0xd2, // movzx edx,dl
        ]);
        self.jmp(commit);
        self.bind(falsy);
        self.bytes(&[0x31, 0xd2]);
        self.bind(commit);
        if pop {
            self.add_sp(-16);
        }
        self.jmp(done);
        self.bind(slow);
        // The local stub has one additional return address. Restore ABI
        // alignment before calling Rust on a final drop or unusual value.
        self.bytes(&[0x48, 0x83, 0xec, 8]);
        self.call_helper_pair(
            H_COND,
            if pop {
                COND_POP_TRUTHY
            } else {
                COND_PEEK_TRUTHY
            },
        );
        self.bytes(&[0x48, 0x83, 0xc4, 8]);
        self.bytes(&[0x49, 0x89, 0xc5]); // r13=returned sp
        self.bind(done);
    }
    pub(super) fn helper_spflag(&mut self, helper: usize, imm: u32, unwind: usize) {
        self.call_helper_pair(helper, imm);
        self.bytes(&[0x49, 0x89, 0xc5]); // r13 = rax (new sp)
        self.bytes(&[0x48, 0x85, 0xd2]); // test rdx, rdx (throw flag)
        self.jcc(0x85, unwind); // jne
    }
    /// Call a SpFlag helper with its packed pc/way argument already in r10d.
    fn helper_spflag_r10(&mut self, helper: usize, unwind: usize) {
        #[cfg(not(target_os = "windows"))]
        {
            self.bytes(&[0x4c, 0x89, 0xe7, 0x44, 0x89, 0xd6, 0x4c, 0x89, 0xea]);
            self.bytes(&[0x41, 0xff, 0x96]);
            self.bytes(&((helper * 8) as i32).to_le_bytes());
        }
        #[cfg(target_os = "windows")]
        {
            self.bytes(&[0x48, 0x83, 0xec, 0x30]); // shadow area and SpFlag result
            self.bytes(&[0x48, 0x8d, 0x4c, 0x24, 0x20]); // rcx=&result
            self.bytes(&[0x4c, 0x89, 0xe2, 0x45, 0x89, 0xd0]); // rdx=ctx; r8d=packed pc
            self.bytes(&[0x4d, 0x89, 0xe9, 0x41, 0xff, 0x96]); // r9=sp; call helper
            self.bytes(&((helper * 8) as i32).to_le_bytes());
            self.bytes(&[
                0x48, 0x8b, 0x44, 0x24, 0x20, 0x48, 0x8b, 0x54, 0x24, 0x28, 0x48, 0x83, 0xc4, 0x30,
            ]);
        }
        self.bytes(&[0x49, 0x89, 0xc5, 0x48, 0x85, 0xd2]);
        self.jcc(0x85, unwind);
    }
    /// Shorten branches whose displacement already fits. Compaction can
    /// only reduce the distance. Remap every externally visible entry point
    /// with the same cumulative byte counts as the internal labels.
    pub(crate) fn finish(mut self, pcs: &mut [u32], entries: &mut [usize]) -> Vec<u8> {
        // Large bodies can have thousands of labels. Keep their original
        // instruction widths so each branch takes a single patch and all
        // bytecode, stub and numeric entry offsets stay valid as emitted.
        if self.patches.len() >= 128 {
            for &(at, label) in &self.patches {
                let target = self.labels[label].expect("unbound x64 JIT label");
                let delta = target as i64 - (at + 4) as i64;
                let delta = i32::try_from(delta).expect("x64 JIT branch exceeds rel32");
                self.code[at..at + 4].copy_from_slice(&delta.to_le_bytes());
            }
            return self.code;
        }
        let mut cuts = Vec::with_capacity(self.patches.len());
        let mut removed = 0;
        for &(at, label) in &self.patches {
            let end = at + 4;
            let target = self.labels[label].expect("unbound x64 JIT label");
            let delta = target as i64 - end as i64;
            let saved = match self.code[at - 1] {
                0xe8 => 0, // call rel32
                0xe9 if delta == 0 => 5,
                0xe9 if i8::try_from(delta).is_ok() => 3,
                0x80..=0x8f if i8::try_from(delta).is_ok() => 4,
                _ => 0,
            };
            if saved != 0 {
                removed += saved;
                cuts.push((end, removed));
            }
        }
        let relocate = |off: usize| {
            let i = cuts.partition_point(|&(end, _)| end <= off);
            if i == 0 {
                off
            } else {
                off - cuts[i - 1].1
            }
        };
        for offset in pcs {
            *offset = relocate(*offset as usize) as u32;
        }
        for offset in entries {
            *offset = relocate(*offset);
        }
        for pos in self.labels.iter_mut().flatten() {
            *pos = relocate(*pos);
        }
        let mut cursor = 0;
        let mut removed = 0;
        let mut cuts = cuts.into_iter().peekable();
        for (at, label) in self.patches {
            let end = at + 4;
            let new_removed = if cuts.peek().is_some_and(|&(pos, _)| pos == end) {
                cuts.next().unwrap().1
            } else {
                removed
            };
            let saved = new_removed - removed;
            let start = at
                - match saved {
                    3 | 5 => 1,
                    4 => 2,
                    _ => 0,
                };
            if removed != 0 {
                self.code.copy_within(cursor..start, cursor - removed);
            }
            let new_end = end - new_removed;
            let delta = self.labels[label].unwrap() as i64 - new_end as i64;
            match saved {
                5 => {}
                3 | 4 => {
                    let op = if saved == 3 {
                        0xeb
                    } else {
                        self.code[at - 1] - 0x10
                    };
                    self.code[new_end - 2] = op;
                    self.code[new_end - 1] = i8::try_from(delta).unwrap() as u8;
                }
                _ => {
                    let delta: i32 = delta.try_into().expect("x64 JIT branch exceeds rel32");
                    self.code[new_end - 4..new_end].copy_from_slice(&delta.to_le_bytes());
                }
            }
            removed = new_removed;
            cursor = end;
        }
        self.code.copy_within(cursor.., cursor - removed);
        self.code.truncate(self.code.len() - removed);
        self.code
    }
}

// Load a receiver without changing any stack value or reference count.
fn emit_prop_receiver(a: &mut Asm, recv: PropRecv, slow: usize) {
    match recv {
        PropRecv::This => {
            // rax=ctx.this_raw; receiver must be Value::Obj; r10=stored Rc pointer.
            a.bytes(&[0x49, 0x8b, 0x44, 0x24, 0x30]);
            a.bytes(&[0x80, 0x38, 0x08]);
            a.jcc(0x85, slow);
            a.bytes(&[0x4c, 0x8b, 0x50, 0x08]);
        }
        PropRecv::Slot(slot) => {
            let off = i32::from(slot) * 16;
            a.load_byte_r15(off);
            a.bytes(&[0x83, 0xf8, 0x08]);
            a.jcc(0x85, slow);
            a.mem(&[0x4d, 0x8b], 0x97, off + 8);
        }
        PropRecv::StackStore | PropRecv::StackAppend => {
            let off = if matches!(recv, PropRecv::StackAppend) {
                -48
            } else {
                -32
            };
            a.cmp_byte_r13(off, 8);
            a.jcc(0x85, slow);
            a.bytes(&[0x4d, 0x8b, 0x55, (off + 8) as u8]); // r10 = receiver below operand(s)
        }
        PropRecv::StackMethod { string_proto, .. } => {
            let object = a.label();
            let ready = a.label();
            a.cmp_byte_r13(-16, 8); // Value::Obj at the top of the operand stack.
            if let Some(proto) = string_proto {
                a.jcc(0x84, object);
                a.cmp_byte_r13(-16, 6); // Value::Str: use the active realm's prototype.
                a.jcc(0x85, slow);
                a.bytes(&[0x4d, 0x8b, 0x54, 0x24, 0x48]); // r10=[r12+72], ctx.interp
                a.bytes(&[0x4d, 0x8b, 0x92]); // r10=[r10+string_proto]
                a.bytes(&proto.to_le_bytes());
                a.jmp(ready);
            } else {
                a.jcc(0x85, slow);
            }
            a.bind(object);
            a.bytes(&[0x4d, 0x8b, 0x95]); // r10=[r13-8], stored receiver Rc pointer
            a.bytes(&(-8i32).to_le_bytes());
            a.bind(ready);
        }
    }
}

// rax addresses the property entry (or entries base with baked offsets). All fallible guards
// precede the refcount increment and stack append, so the slow path sees untouched owners.
fn emit_cloned_prop(a: &mut Asm, accessor_off: i32, value_off: i32, strong: i32, slow: usize) {
    load_packed(a, accessor_off, value_off, slow);
    clone_packed(a, strong);
}

fn load_packed(a: &mut Asm, accessor_off: i32, value_off: i32, slow: usize) {
    a.mem(&[0xf6], 0x80, accessor_off);
    a.bytes(&[crate::value::PROP_ACCESSOR as u8]);
    a.jcc(0x85, slow);
    a.mem(&[0x48, 0x8b], 0x90, value_off);
}

fn decode_packed(a: &mut Asm, strong: i32) {
    use crate::value::{
        PACK_BIGINT, PACK_BOOL, PACK_EMPTY, PACK_NULL, PACK_OBJ, PACK_STR, PACK_SYM, PACK_UNDEFINED,
    };
    const _: () = {
        assert!(PACK_EMPTY >> 48 == (PACK_UNDEFINED >> 48) + 1);
        assert!(PACK_NULL >> 48 == (PACK_UNDEFINED >> 48) + 2);
        assert!(PACK_BOOL >> 48 == (PACK_UNDEFINED >> 48) + 3);
        assert!(PACK_BIGINT >> 48 == (PACK_UNDEFINED >> 48) + 4);
        assert!(PACK_STR >> 48 == (PACK_UNDEFINED >> 48) + 5);
        assert!(PACK_SYM >> 48 == (PACK_UNDEFINED >> 48) + 6);
    };
    a.bytes(&[0x48, 0x89, 0xd0, 0x48, 0xc1, 0xe8, 0x30]); // eax=upper 16 bits
    let number = a.label();
    let object = a.label();
    let boolean = a.label();
    let decoded = a.label();
    let clone_rc = a.label();
    a.bytes(&[0x3d]);
    a.bytes(&((PACK_OBJ >> 48) as u32).to_le_bytes());
    a.jcc(0x84, object);
    // One unsigned range check separates numbers (including canonical NaN)
    // from the seven contiguous positive tags. The first four offsets are
    // already their wide discriminants.
    a.bytes(&[0x2d]);
    a.bytes(&((PACK_UNDEFINED >> 48) as u32).to_le_bytes());
    a.bytes(&[0x83, 0xf8, 6]);
    a.jcc(0x87, number);
    a.bytes(&[0x3c, 3]);
    a.jcc(0x82, decoded);
    a.jcc(0x84, boolean);
    // BigInt, string and symbol all own one Rc with the probed header.
    a.bytes(&[0xff, 0xc0]); // packed offsets 4..6 map to tags 5..7
    a.jmp(clone_rc);
    a.bind(boolean);
    a.bytes(&[0x88, 0xd4]); // mov ah,dl (packed boolean payload)
    a.jmp(decoded);
    a.bind(number);
    a.bytes(&[0xb8, 4, 0, 0, 0]);
    a.jmp(decoded);
    a.bind(object);
    a.bytes(&[0xb8, 8, 0, 0, 0]);
    a.bind(clone_rc);
    a.bytes(&[0x48, 0xc1, 0xe2, 16, 0x48, 0xc1, 0xea, 16]); // remove packed tag
    a.inc_strong_rdx(strong);
    a.bind(decoded);
}

fn clone_packed(a: &mut Asm, strong: i32) {
    decode_packed(a, strong);
    // GetMethod keeps the original receiver below the cloned callee. Its existing
    // stack slot and reference count stay untouched, including on every guard miss.
    a.store_pair_r13(0);
    a.add_sp(16);
}

/// Compact monomorphic property load. Every cached structural fact is rechecked against
/// the live object graph; a miss reaches H_GET_PROP before stack or refcount state changes.
fn emit_prop_word(
    a: &mut Asm,
    layout: &crate::value::JitLayout,
    st: crate::bytecode::IcState,
    recv: Option<PropRecv>,
    slow: usize,
) -> bool {
    emit_shape_word(a, layout, st, None, recv, slow)
}

// Two own shapes with the same field location may share the entire
// descriptor and load sequence. Prototype walks remain monomorphic.
fn emit_shape_word(
    a: &mut Asm,
    layout: &crate::value::JitLayout,
    st: crate::bytecode::IcState,
    alternate: Option<u32>,
    recv: Option<PropRecv>,
    slow: usize,
) -> bool {
    if !layout.valid
        || st.depth > 3
        || (st.depth >= 2 && st.mid_ok & 1 == 0)
        || (st.depth == 3 && st.mid_ok & 2 == 0)
        || layout.entry_size.checked_mul(st.slot as usize).is_none()
    {
        return false;
    }
    let Ok(rcv) = i32::try_from(layout.obj_from_rc) else {
        return false;
    };
    let Ok(exotic) = i32::try_from(layout.obj_exotic) else {
        return false;
    };
    let Ok(plain) = i32::try_from(layout.obj_ic_plain) else {
        return false;
    };
    let Ok(shape) = i32::try_from(layout.obj_props + layout.props_shape) else {
        return false;
    };
    let Ok(proto) = i32::try_from(layout.obj_proto) else {
        return false;
    };
    let Ok(entries) = i32::try_from(layout.obj_props + layout.props_entries + 8) else {
        return false;
    };
    let Ok(entries_len) = i32::try_from(layout.obj_props + layout.props_entries) else {
        return false;
    };
    let Some(entry_base) = layout.entry_size.checked_mul(st.slot as usize) else {
        return false;
    };
    let Ok(value_off) = i32::try_from(entry_base + layout.entry_value) else {
        return false;
    };
    let Ok(accessor_off) = i32::try_from(entry_base + layout.entry_accessor) else {
        return false;
    };

    // None means the preceding field has already placed an object in
    // r10. Restrict such chained reads to ordinary objects throughout.
    if let Some(recv) = recv {
        emit_prop_receiver(a, recv, slow);
    }

    let guard_object = |a: &mut Asm, expected: u32, slow: usize| {
        // Fold the Rc header into field offsets, retaining the raw pointer.
        // Array and string method receivers can use the live PIC
        // when the ordinary-object snapshot declines.
        a.ordinary(2, rcv + plain, rcv + exotic, layout.exotic_none_tag, slow);
        a.mem(&[0x41, 0x81], 0xba, rcv + shape);
        a.bytes(&expected.to_le_bytes());
        if let Some(other) = alternate {
            debug_assert_eq!(st.depth, 0);
            let hit = a.label();
            a.jcc(0x84, hit);
            a.mem(&[0x41, 0x81], 0xba, rcv + shape);
            a.bytes(&other.to_le_bytes());
            a.jcc(0x85, slow);
            a.bind(hit);
        } else {
            a.jcc(0x85, slow);
        }
    };
    guard_object(a, st.recv_shape, slow);
    for hop in 1..=st.depth {
        a.mem(&[0x4d, 0x8b], 0x92, rcv + proto);
        a.bytes(&[0x4d, 0x85, 0xd2]);
        a.jcc(0x84, slow);
        let expected = if hop == st.depth {
            st.holder_shape
        } else if hop == 1 {
            st.mid_shape
        } else {
            st.mid2_shape
        };
        guard_object(a, expected, slow);
    }

    // Recheck the live length before dereferencing a cached entry, even after shape guards.
    a.mem(&[0x49, 0x81], 0xba, rcv + entries_len);
    a.bytes(&st.slot.to_le_bytes());
    a.jcc(0x86, slow);
    // rax=entries data. Only borrow the packed word after the descriptor check.
    if st.slot >= 2 {
        // The live length check rules out an inline map.
        a.mem(
            &[0x49, 0x8b],
            0x82,
            rcv + entries + 8 + layout.vec_ptr_off as i32,
        );
    } else {
        a.entries(layout, rcv + entries, 2, 0);
    }
    load_packed(a, accessor_off, value_off, slow);
    true
}

// Both arms borrow into rdx. No stack or owner changes on a miss.
fn emit_site_word(
    a: &mut Asm,
    layout: &crate::value::JitLayout,
    site: background::Site,
    recv: Option<PropRecv>,
    miss: usize,
) -> bool {
    if let Some(st) = site.preferred {
        return emit_prop_word(a, layout, st, recv, miss);
    }
    let Some([first, second]) = site.own_pair else {
        return false;
    };
    if first.slot == second.slot {
        return emit_shape_word(a, layout, first, Some(second.recv_shape), recv, miss);
    }
    let next = a.label();
    let hit = a.label();
    if !emit_prop_word(a, layout, first, recv, next) {
        return false;
    }
    a.jmp(hit);
    a.bind(next);
    // Own reads preserve r10, except if the receiver tag check failed.
    if !emit_prop_word(a, layout, second, recv, miss) {
        a.jmp(miss);
    }
    a.bind(hit);
    true
}

fn prop_probe_offsets(layout: &crate::value::JitLayout) -> Option<[i32; 11]> {
    if !layout.valid {
        return None;
    }
    let offsets = [
        layout.obj_from_rc,
        layout.obj_exotic,
        layout.obj_ic_plain,
        layout.obj_props + layout.props_shape,
        layout.obj_proto,
        layout.obj_props + layout.props_entries + 8,
        layout.obj_props + layout.props_entries,
        layout.entry_size,
        layout.entry_accessor,
        layout.entry_value,
        layout.rc_strong_off,
    ];

    let mut result = [0; 11];
    for (out, input) in result.iter_mut().zip(offsets) {
        *out = i32::try_from(input).ok()?;
    }
    Some(result)
}

const STORE_PROBES: usize = 8;
const BORROW_FIELD: usize = STORE_PROBES + 3;
const FIELD_PROBES: usize = BORROW_FIELD + 1;
type ProbeAddresses = [usize; FIELD_PROBES + call_sites::COUNT];

// Each compiled chunk pins the executable probe allocation it calls. The thread-local
// cache shares code across engines with the same measured layout; replacing the cache never
// invalidates existing chunks. The probes embed no object, realm, cache or chunk pointers.
pub(super) struct PropProbes {
    mem: *mut u8,
    len: usize,
    entries: ProbeAddresses,
    layout_key: (
        [i32; 11],
        [u8; 3],
        [i32; 6],
        Option<[i32; 3]>,
        (usize, bool, usize, usize),
    ),
}

thread_local! {
    static PROP_PROBES: RefCell<Option<Rc<PropProbes>>> = const { RefCell::new(None) };
}

impl PropProbes {
    fn addresses(&self) -> ProbeAddresses {
        self.entries.map(|off| self.mem as usize + off)
    }
    fn for_layout(
        layout: &crate::value::JitLayout,
        ilayout: &crate::interpreter::InterpLayout,
    ) -> Option<Rc<Self>> {
        let layout_key = (
            prop_probe_offsets(layout)?,
            [
                layout.exotic_none_tag,
                layout.exotic_array_tag,
                layout.exotic_strwrap_tag,
            ],
            [
                layout.scope_gen.try_into().ok()?,
                layout.scope_parent.try_into().ok()?,
                layout.parent_gen.try_into().ok()?,
                layout.binding_init.try_into().ok()?,
                layout.binding_mutable.try_into().ok()?,
                (layout.binding_value + 8).try_into().ok()?,
            ],
            short_key_offsets(layout),
            (
                layout.gc_data_off,
                ilayout.valid,
                ilayout.depth,
                ilayout.gc_tick,
            ),
        );
        PROP_PROBES.with(|cache| {
            if let Some(probes) = cache
                .borrow()
                .as_ref()
                .filter(|p| p.layout_key == layout_key)
            {
                return Some(probes.clone());
            }
            let mut a = Asm::new();
            let mut entries = [0; FIELD_PROBES + call_sites::COUNT];
            for (key, entry) in entries[..FIELD_PROBES].iter_mut().enumerate() {
                *entry = a.code.len();
                if key == BORROW_FIELD {
                    predicates::borrow_field(&mut a, layout);
                    continue;
                }
                if key >= STORE_PROBES {
                    fast_paths::emit_store(&mut a, layout, key - STORE_PROBES);
                    continue;
                }
                if key >= 4 {
                    let probe = match key {
                        4 => names::Probe::Load,
                        5 => names::Probe::Update,
                        6 => names::Probe::BorrowObject,
                        7 => names::Probe::Store,
                        _ => unreachable!(),
                    };
                    names::emit(&mut a, layout, probe);
                    continue;
                }
                let recv = if key == 0 {
                    PropRecv::This
                } else {
                    PropRecv::StackMethod {
                        string_proto: (key & 1 != 0).then_some(0),
                        array: key & 2 != 0,
                    }
                };
                emit_prop_probe(&mut a, layout, recv);
            }
            call_sites::emit_shared(&mut a, layout, ilayout, &mut entries[FIELD_PROBES..])?;
            let code = a.finish(&mut [], &mut entries);
            let mem = unsafe { sys::alloc_exec(code.as_ptr(), code.len()) };
            if mem.is_null() {
                return None;
            }
            let probes = Rc::new(Self {
                mem,
                len: code.len(),
                entries,
                layout_key,
            });
            *cache.borrow_mut() = Some(probes.clone());
            Some(probes)
        })
    }
}

impl Drop for PropProbes {
    fn drop(&mut self) {
        unsafe {
            sys::free_exec(self.mem, self.len);
        }
    }
}

/// Emit a call to a shared leaf probe pinned by this JitCode. Each site supplies its receiver
/// and live cache; a failed guard returns to the existing checked property helper.
fn emit_live_prop_value(
    a: &mut Asm,
    probes: Option<ProbeAddresses>,
    cache: usize,
    recv: PropRecv,
    slow: usize,
) -> bool {
    let Some(probes) = probes else {
        return false;
    };
    let key = match recv {
        PropRecv::StackMethod {
            string_proto,
            array,
        } => usize::from(string_proto.is_some()) | (usize::from(array) << 1),
        _ => 0,
    };
    let target = probes[key];
    emit_prop_receiver(a, recv, slow);
    a.bytes(&[0x49, 0xb8]); // r8=cache
    a.bytes(&(cache as u64).to_le_bytes());
    a.bytes(&[0x48, 0xb8]); // rax=shared probe entry
    a.bytes(&(target as u64).to_le_bytes());
    a.bytes(&[0xff, 0xd0]); // internal leaf call, with no Rust or JS calls inside
    a.bytes(&[0x85, 0xc0]);
    a.jcc(0x84, slow);
    true
}

fn short_key_offsets(layout: &crate::value::JitLayout) -> Option<[i32; 3]> {
    if !layout.key_probe_ok {
        return None;
    }
    Some([
        (layout.entry_key + layout.str_ptr_word).try_into().ok()?,
        (layout.entry_key + layout.str_len_word).try_into().ok()?,
        layout.str_data_off.try_into().ok()?,
    ])
}

/// rax points at the bounds-checked entry, r8 at its cache. Recheck the
/// complete key on an ordinary shape miss or a key-checked array hit.
/// On failure leave all operand owners untouched.
fn check_short_key(a: &mut Asm, [ptr, len, data]: [i32; 3], slow: usize) {
    use crate::bytecode::{IC_OFF_MID2_SHAPE, IC_OFF_MID_OK, IC_OFF_MID_SHAPE};
    let wide = a.label();
    let short = a.label();
    let ok = a.label();
    a.mem(&[0x45, 0x0f, 0xb6], 0x88, IC_OFF_MID_OK as i32); // r9d=key length
    a.bytes(&[0x41, 0x83, 0xf9, 2]);
    a.jcc(0x82, slow);
    a.mem(&[0x4c, 0x39], 0x88, len); // cmp [rax+len],r9
    a.jcc(0x85, slow);
    a.mem(&[0x4c, 0x8b], 0x90, ptr); // r10=RcBox
    a.bytes(&[0x41, 0x83, 0xf9, 8]);
    a.jcc(0x87, wide);
    a.bytes(&[0x41, 0x83, 0xf9, 4]);
    a.jcc(0x82, short);
    for width in [4, 2] {
        if width == 2 {
            a.bind(short);
        }
        let load: &[u8] = if width == 4 {
            &[0x41, 0x8b]
        } else {
            &[0x41, 0x0f, 0xb7]
        };
        a.mem(load, 0x92, data); // edx=first word
        a.mem(&[0x41, 0x3b], 0x90, IC_OFF_MID_SHAPE as i32);
        a.jcc(0x85, slow);
        a.bytes(if width == 4 {
            &[0x43, 0x8b]
        } else {
            &[0x43, 0x0f, 0xb7]
        });
        a.bytes(&[0x94, 0x0a]); // edx=[r10+r9+data-width]
        a.bytes(&(data - width).to_le_bytes());
        a.mem(&[0x41, 0x3b], 0x90, IC_OFF_MID2_SHAPE as i32);
        a.jcc(0x85, slow);
        if width == 4 {
            a.jmp(ok);
        }
    }
    a.jmp(ok);
    // Only a way-zero own probe can carry a length above eight.
    // Compare the first eight bytes in the live way and the last eight
    // in the site's suffix cell. Read the middle eight only for 17–24.
    a.bind(wide);
    const SUFFIX: i32 =
        (crate::bytecode::PROP_IC_WAYS * std::mem::size_of::<crate::bytecode::IcState>()) as i32;
    a.mem(&[0x49, 0x8b], 0x92, data);
    a.mem(&[0x49, 0x3b], 0x90, IC_OFF_MID_SHAPE as i32);
    a.jcc(0x85, slow);
    a.bytes(&[0x4b, 0x8b, 0x94, 0x0a]);
    a.bytes(&(data - 8).to_le_bytes());
    a.mem(&[0x49, 0x3b], 0x90, SUFFIX);
    a.jcc(0x85, slow);
    a.bytes(&[0x41, 0x83, 0xf9, 16]);
    a.jcc(0x86, ok);
    a.mem(&[0x49, 0x8b], 0x92, data + 8);
    a.mem(&[0x49, 0x3b], 0x90, SUFFIX + IC_OFF_MID_SHAPE as i32);
    a.jcc(0x85, slow);
    a.bind(ok);
}

// First-way probes keep the common own-field and immediate-prototype
// method cases straight-line. r10 and r8 stay intact for the full PIC.
// Do not speculate about primitive receivers or accessor descriptors.
fn first_entry(a: &mut Asm, layout: &crate::value::JitLayout, method: bool, retry: usize) {
    use crate::bytecode::{IC_OFF_DEPTH, IC_OFF_HOLDER_SHAPE, IC_OFF_RECV_SHAPE, IC_OFF_SLOT};
    let [body, exotic, plain, shape, proto, entries, len, size, ..] =
        prop_probe_offsets(layout).expect("validated property probe layout");
    a.mem(&[0x41, 0x80], 0xb8, IC_OFF_DEPTH as i32);
    a.bytes(&[u8::from(method)]);
    a.jcc(0x85, retry);
    a.mem(&[0x4d, 0x8d], 0x9a, body);
    let guard = |a: &mut Asm, offset: u32| {
        a.ordinary(3, plain, exotic, layout.exotic_none_tag, retry);
        a.mem(&[0x41, 0x8b], 0x80, offset as i32);
        a.mem(&[0x41, 0x39], 0x83, shape);
        a.jcc(0x85, retry);
    };
    let keyed = short_key_offsets(layout).filter(|_| !method);
    if keyed.is_some() {
        a.ordinary(3, plain, exotic, layout.exotic_none_tag, retry);
    } else {
        guard(a, IC_OFF_RECV_SHAPE);
    }
    if method {
        a.mem(&[0x4d, 0x8b], 0x9b, proto);
        a.bytes(&[0x4d, 0x85, 0xdb]);
        a.jcc(0x84, retry);
        a.mem(&[0x4d, 0x8d], 0x9b, body);
        guard(a, IC_OFF_HOLDER_SHAPE);
    }
    a.mem(&[0x45, 0x8b], 0x88, IC_OFF_SLOT as i32);
    a.mem(&[0x4d, 0x39], 0x8b, len);
    a.jcc(0x86, retry);
    a.entries(layout, entries, 3, 0);
    a.bytes(&[0x4d, 0x69, 0xc9]);
    a.bytes(&size.to_le_bytes());
    a.bytes(&[0x4c, 0x01, 0xc8]);
    if let Some(offsets) = keyed {
        // Objects that differ in later fields often share an earlier slot.
        // On shape mismatch prove the name from the live entry instead.
        // The ordinary-object and bounds checks above apply to both arms.
        let decode = a.label();
        let restore = a.label();
        a.mem(&[0x41, 0x8b], 0x88, IC_OFF_RECV_SHAPE as i32);
        a.mem(&[0x41, 0x39], 0x8b, shape);
        a.jcc(0x84, decode);
        a.bytes(&[0x4c, 0x89, 0xd1]); // rcx saves r10 for the remaining ways
        check_short_key(a, offsets, restore);
        a.jmp(decode);
        a.bind(restore);
        a.bytes(&[0x49, 0x89, 0xca]); // r10 = rcx
        a.jmp(retry);
        a.bind(decode);
    }
}

fn first_way(a: &mut Asm, layout: &crate::value::JitLayout, method: bool, slow: usize) {
    let [.., flags, value, strong] = prop_probe_offsets(layout).unwrap();
    let retry = a.label();
    first_entry(a, layout, method, retry);
    load_packed(a, flags, value, slow);
    if method {
        predicates::unpack_object(a, retry);
        a.bytes(&[0x4c, 0x89, 0xd2, 0xb8, 8, 0, 0, 0]);
        a.inc_strong_rdx(strong);
        a.store_pair_r13(0);
        a.add_sp(16);
    } else {
        clone_packed(a, strong);
    }
    a.bytes(&[0xb8, 1, 0, 0, 0, 0xc3]);
    a.bind(retry);
}

// r12-r15 retain the JIT frame registers. Only a successful probe advances r13;
// rax, rcx, rdx and r8-r11 are scratch. No safepoint or unwind occurs inside this leaf.
fn emit_prop_probe(a: &mut Asm, layout: &crate::value::JitLayout, recv: PropRecv) {
    let slow = a.label();
    use crate::bytecode::{
        IC_OFF_DEPTH, IC_OFF_HOLDER_SHAPE, IC_OFF_MID2_SHAPE, IC_OFF_MID_OK, IC_OFF_MID_SHAPE,
        IC_OFF_RECV_SHAPE, IC_OFF_SLOT,
    };
    let [rcv, exotic, plain, shape, proto, entries, entries_len, entry_size, accessor, value, strong] =
        prop_probe_offsets(layout).expect("validated property probe layout");

    let probe = a.label();
    let miss = a.label();
    let done = a.label();
    first_way(
        a,
        layout,
        matches!(recv, PropRecv::StackMethod { .. }),
        slow,
    );
    // Internal leaf ABI: r8=cache, r10=receiver; preserve its pointer in rdx across misses.
    // The decoder may overwrite rdx only after the final structural guard.
    a.bytes(&[0x4c, 0x89, 0xd2]); // rdx=r10
    a.bytes(&[0xb9]); // ecx=remaining cache ways
    a.bytes(&(crate::bytecode::PROP_IC_WAYS as u32).to_le_bytes());
    a.bind(probe);
    a.bytes(&[0x49, 0x89, 0xd2]); // restore r10=receiver
    a.bytes(&[0x45, 0x0f, 0xb6, 0x88]);
    a.bytes(&IC_OFF_DEPTH.to_le_bytes());
    let keyed = short_key_offsets(layout)
        .filter(|_| matches!(recv, PropRecv::StackMethod { array: true, .. }))
        .map(|offsets| (a.label(), offsets));
    if let Some((array, _)) = keyed {
        a.bytes(&[0x41, 0x83, 0xf9, crate::bytecode::IC_ARR_KEYCHK | 1]);
        a.jcc(0x84, array);
    }
    a.bytes(&[0x41, 0x83, 0xf9, 3]);
    let special = a.label();
    a.jcc(0x87, special);

    let guard_object = |a: &mut Asm, cache_shape: u32, receiver: bool| {
        a.mem(&[0x4d, 0x8d], 0x9a, rcv); // r11 = Object
        if let (
            true,
            PropRecv::StackMethod {
                string_proto,
                array,
            },
        ) = (receiver, recv)
        {
            a.mem(&[0x41, 0x80], 0xbb, exotic);
            a.bytes(&[layout.exotic_none_tag]);
            let accepted = a.label();
            a.jcc(0x84, accepted);
            if array {
                let skip_array = a.label();
                a.bytes(&[0x45, 0x85, 0xc9]); // test r9d,r9d: array must be a non-holder
                a.jcc(0x84, skip_array);
                a.bytes(&[0x41, 0x80, 0xbb]);
                a.bytes(&exotic.to_le_bytes());
                a.bytes(&[layout.exotic_array_tag]);
                a.jcc(0x84, accepted);
                a.bind(skip_array);
            }
            if string_proto.is_some() {
                a.bytes(&[0x41, 0x80, 0xbb]);
                a.bytes(&exotic.to_le_bytes());
                a.bytes(&[layout.exotic_strwrap_tag]);
                a.jcc(0x84, accepted);
            }
            a.jmp(miss);
            a.bind(accepted);
            a.mem(&[0x41, 0x80], 0xbb, plain);
            a.bytes(&[0]);
            a.jcc(0x84, miss);
        } else {
            a.ordinary(3, plain, exotic, layout.exotic_none_tag, miss);
        }
        a.bytes(&[0x41, 0x8b, 0x80]); // eax=cache shape
        a.bytes(&cache_shape.to_le_bytes());
        a.bytes(&[0x41, 0x39, 0x83]); // cmp [r11+shape],eax
        a.bytes(&shape.to_le_bytes());
        a.jcc(0x85, miss);
    };
    let follow_proto = |a: &mut Asm| {
        a.bytes(&[0x4d, 0x8b, 0x93]);
        a.bytes(&proto.to_le_bytes());
        a.bytes(&[0x4d, 0x85, 0xd2]);
        a.jcc(0x84, miss);
    };
    guard_object(a, IC_OFF_RECV_SHAPE, true);
    let holder = a.label();
    let single_hop = a.label();
    a.bytes(&[0x45, 0x85, 0xc9]);
    a.jcc(0x84, holder);
    follow_proto(a);
    a.bytes(&[0x41, 0x83, 0xf9, 1]);
    a.jcc(0x84, single_hop);
    for (bit, offset) in [(1, IC_OFF_MID_SHAPE), (2, IC_OFF_MID2_SHAPE)] {
        a.bytes(&[0x41, 0xf6, 0x80]);
        a.bytes(&IC_OFF_MID_OK.to_le_bytes());
        a.bytes(&[bit]);
        a.jcc(0x84, miss);
        guard_object(a, offset, false);
        follow_proto(a);
        if bit == 1 {
            a.bytes(&[0x41, 0x83, 0xf9, 2]);
            a.jcc(0x84, single_hop);
        }
    }
    a.bind(single_hop);
    guard_object(a, IC_OFF_HOLDER_SHAPE, false);
    a.bind(holder);

    let entry = |a: &mut Asm| {
        // A live bounds check makes slot*entry_size safe: a real Vec allocation covers that slot.
        a.bytes(&[0x45, 0x8b, 0x88]); // r9d=slot (zero extended)
        a.bytes(&IC_OFF_SLOT.to_le_bytes());
        a.bytes(&[0x4d, 0x39, 0x8b]); // cmp [r11+entries_len],r9
        a.bytes(&entries_len.to_le_bytes());
        a.jcc(0x86, miss);
        a.entries(layout, entries, 3, 0);
        a.bytes(&[0x4d, 0x69, 0xc9]); // imul r9,r9,entry_size
        a.bytes(&entry_size.to_le_bytes());
        a.bytes(&[0x4c, 0x01, 0xc8]); // rax+=r9
    };
    entry(a);
    let decode = a.label();
    a.bind(decode);
    emit_cloned_prop(a, accessor, value, strong, slow);
    a.jmp(done);

    // IC_ABSENT stores the number of ordinary objects in slot. Recheck
    // every shape on the live chain, including the terminating null.
    // An array or wrapper may supply properties outside its shape, even
    // when this probe also accepts such receivers for positive lookups.
    a.bind(special);
    a.bytes(&[0x41, 0x81, 0xf9]);
    a.bytes(&u32::from(crate::bytecode::IC_ABSENT).to_le_bytes());
    a.jcc(0x85, miss);
    a.mem(&[0x45, 0x8b], 0x88, IC_OFF_SLOT as i32); // r9d = levels
    let last = a.label();
    for (i, offset) in [
        IC_OFF_RECV_SHAPE,
        IC_OFF_MID_SHAPE,
        IC_OFF_MID2_SHAPE,
        IC_OFF_HOLDER_SHAPE,
    ]
    .into_iter()
    .enumerate()
    {
        guard_object(a, offset, false);
        a.bytes(&[0x41, 0x83, 0xf9, i as u8 + 1]);
        if i < 3 {
            a.jcc(0x84, last);
            follow_proto(a);
        } else {
            a.jcc(0x85, miss);
        }
    }
    a.bind(last);
    a.mem(&[0x49, 0x83], 0xbb, proto);
    a.bytes(&[0]);
    a.jcc(0x85, miss);
    a.mov_pair_imm(0, 0); // undefined
    a.store_pair_r13(0);
    a.add_sp(16);
    a.jmp(done);
    if let Some((array, offsets)) = keyed {
        a.bind(array);
        guard_object(a, IC_OFF_RECV_SHAPE, true);
        follow_proto(a);
        a.mem(&[0x4d, 0x8d], 0x9a, rcv);
        a.ordinary(3, plain, exotic, layout.exotic_array_tag, miss);
        a.mem(&[0x41, 0x8b], 0x80, IC_OFF_HOLDER_SHAPE as i32);
        a.mem(&[0x41, 0x39], 0x83, shape);
        a.jcc(0x85, miss);
        entry(a);
        check_short_key(a, offsets, slow);
        a.jmp(decode);
    }
    a.bind(miss);
    a.bytes(&[0x49, 0x81, 0xc0]); // next cache way
    a.bytes(&(std::mem::size_of::<crate::bytecode::IcState>() as u32).to_le_bytes());
    a.bytes(&[0xff, 0xc9]); // dec ecx
    a.jcc(0x85, probe);
    a.jmp(slow);
    a.bind(done);
    a.bytes(&[0xb8, 1, 0, 0, 0, 0xc3]); // success; return to call site
    a.bind(slow);
    a.bytes(&[0x31, 0xc0, 0xc3]); // miss, with stack and owners untouched
}

/// Read a known numeric dense mirror without boxing the receiver or calling a helper.
/// Holes, non-numeric elements, accessors and exotic receivers keep the checked path.
// On success: rax=index, rdx=dense sidecar, r11=object. All checks precede mutation.
fn emit_elem_local_guard(
    a: &mut Asm,
    layout: &crate::value::JitLayout,
    slot: u16,
    key_offset: i32,
    nonplain: usize,
    slow: usize,
) -> bool {
    let offsets = [
        layout.obj_from_rc,
        layout.obj_exotic,
        layout.obj_ic_plain,
        layout.obj_props + layout.props_mirror_flags,
        layout.obj_props + layout.props_elems,
        layout.dense_mirror + layout.vec_ptr_off,
        layout.dense_mirror + layout.vec_len_off,
    ];
    if !layout.valid || offsets.iter().any(|&off| off > i32::MAX as usize) {
        return false;
    }
    let [rcv, exotic, plain, flags, elems, _mirror_ptr, mirror_len] = offsets.map(|v| v as i32);
    a.cmp_byte_r13(key_offset, 4);
    a.jcc(0x85, slow);
    let off = i32::from(slot) * 16;
    a.load_byte_r15(off);
    a.bytes(&[0x83, 0xf8, 8]);
    a.jcc(0x85, slow);
    // Convert exactly to a canonical uint32 array index (0..2^32-2). Negative zero is 0.
    a.bytes(&[0xf2, 0x49, 0x0f, 0x2c, 0x85]);
    a.bytes(&(key_offset + 8).to_le_bytes());
    a.bytes(&[0xb9]);
    a.bytes(&(u32::MAX - 1).to_le_bytes());
    a.bytes(&[0x48, 0x39, 0xc8]);
    a.jcc(0x87, slow);
    a.bytes(&[0xf2, 0x48, 0x0f, 0x2a, 0xc0]); // cvtsi2sd xmm0,rax
    a.bytes(&[0x66, 0x41, 0x0f, 0x2e, 0x85]);
    a.bytes(&(key_offset + 8).to_le_bytes());
    a.jcc(0x85, slow);
    a.jcc(0x8a, slow);
    a.bytes(&[0x4d, 0x8b, 0x97]);
    a.bytes(&(off + 8).to_le_bytes()); // receiver in r10
    a.bytes(&[0x4d, 0x89, 0xd3, 0x49, 0x81, 0xc3]);
    a.bytes(&rcv.to_le_bytes()); // object in r11
    a.bytes(&[0x41, 0x0f, 0xb6, 0x8b]);
    a.bytes(&exotic.to_le_bytes());
    let plain_exotic = a.label();
    a.bytes(&[0x83, 0xf9, layout.exotic_none_tag]);
    a.jcc(0x84, plain_exotic);
    a.bytes(&[0x83, 0xf9, layout.exotic_array_tag]);
    a.jcc(0x85, slow);
    a.bind(plain_exotic);
    a.bytes(&[0x41, 0x80, 0xbb]);
    a.bytes(&plain.to_le_bytes());
    a.bytes(&[0]);
    a.jcc(0x84, nonplain);
    let mask = crate::value::MIRROR_OK | crate::value::MIRROR_NO_HOLES;
    a.bytes(&[0x41, 0x0f, 0xb6, 0x8b]);
    a.bytes(&flags.to_le_bytes());
    a.bytes(&[0x83, 0xe1, mask, 0x83, 0xf9, mask]);
    a.jcc(0x85, slow);
    a.bytes(&[0x49, 0x8b, 0x93]);
    a.bytes(&elems.to_le_bytes());
    a.bytes(&[0x48, 0x85, 0xd2]);
    a.jcc(0x84, slow);
    a.bytes(&[0x48, 0x3b, 0x82]);
    a.bytes(&mirror_len.to_le_bytes());
    a.jcc(0x83, slow);
    true
}

fn emit_elem_local_number(
    a: &mut Asm,
    layout: &crate::value::JitLayout,
    slot: u16,
    slow: usize,
) -> bool {
    if !emit_elem_local_guard(a, layout, slot, -16, slow, slow) {
        return false;
    }
    let mirror_ptr = (layout.dense_mirror + layout.vec_ptr_off) as i32;
    a.bytes(&[0x48, 0x8b, 0x92]);
    a.bytes(&mirror_ptr.to_le_bytes());
    a.bytes(&[0xf2, 0x0f, 0x10, 0x04, 0xc2]); // xmm0=mirror[index]
    a.bytes(&[0xb8, 4, 0, 0, 0, 0x31, 0xd2]);
    a.store_pair_r13(-16);
    a.bytes(&[0xf2, 0x41, 0x0f, 0x11, 0x85]);
    a.bytes(&(-8i32).to_le_bytes());
    true
}

fn emit_set_elem_local_number(
    a: &mut Asm,
    layout: &crate::value::JitLayout,
    slot: u16,
    keep: bool,
    nonplain: usize,
    slow: usize,
) -> bool {
    let offsets = [
        layout.dense_elems + layout.vec_ptr_off,
        layout.dense_elems + layout.vec_len_off,
        layout.obj_props + layout.props_entries + 8,
        layout.obj_props + layout.props_entries,
        layout.entry_size,
        layout.entry_value,
        layout.obj_props + layout.props_mirror_flags,
        layout.dense_mirror + layout.vec_ptr_off,
    ];
    // The current packed Property stores numeric f64 bits directly. Other layouts
    // continue through the checked helper rather than depending on a tag guess.
    if layout.entry_accessor != layout.entry_value + 8
        || offsets.iter().any(|&off| off > i32::MAX as usize)
    {
        return false;
    }
    let [elements, elements_len, entries, entries_len, stride, value, flags, mirror] =
        offsets.map(|v| v as i32);
    if !emit_elem_local_guard(a, layout, slot, -32, nonplain, slow) {
        return false;
    }
    a.cmp_byte_r13(-16, 4);
    a.jcc(0x85, slow);
    a.bytes(&[0xf2, 0x41, 0x0f, 0x10, 0x4d, 0xf8]); // xmm1=value
    a.bytes(&[0x66, 0x0f, 0x2e, 0xc9]); // ucomisd xmm1,xmm1
    a.jcc(0x8a, slow); // NaNs need canonical packing / mirror-hole handling.
    a.bytes(&[0x48, 0x3b, 0x82]); // index < elements.len
    a.bytes(&elements_len.to_le_bytes());
    a.jcc(0x83, slow);
    a.bytes(&[0x4c, 0x8b, 0x82]); // r8=elements.data
    a.bytes(&elements.to_le_bytes());
    a.bytes(&[0x45, 0x8b, 0x04, 0x80]); // r8d=elements[index]
    a.bytes(&[0x4d, 0x3b, 0x83]); // entry slot < entries.len (rejects NO_SLOT)
    a.bytes(&entries_len.to_le_bytes());
    a.jcc(0x83, slow);
    a.bytes(&[0x4d, 0x69, 0xc0]); // r8 *= entry stride
    a.bytes(&stride.to_le_bytes());
    a.entries(layout, entries, 3, 2);
    a.bytes(&[0x4d, 0x01, 0xc2]); // r10=entry
                                  // MIRROR_OK|NO_HOLES proves every covered property is writable numeric data.
                                  // No allocation, JS call or fallible guard occurs between this point and commit.
    a.bytes(&[0xf2, 0x41, 0x0f, 0x11, 0x8a]);
    a.bytes(&value.to_le_bytes());
    a.bytes(&[0x48, 0x8b, 0x92]); // rdx=mirror.data
    a.bytes(&mirror.to_le_bytes());
    a.bytes(&[0xf2, 0x0f, 0x11, 0x0c, 0xc2]); // mirror[index]=value
    a.bytes(&[0x41, 0x80, 0xa3]);
    a.bytes(&flags.to_le_bytes());
    a.bytes(&[!crate::value::MIRROR_ALL_I32]);
    if keep {
        a.bytes(&[0xb8, 4, 0, 0, 0, 0x31, 0xd2]);
        a.store_pair_r13(-32);
        a.bytes(&[0xf2, 0x41, 0x0f, 0x11, 0x4d, 0xe8]); // result payload at -24
        a.bytes(&[0x49, 0x83, 0xed, 0x10]);
    } else {
        a.bytes(&[0x49, 0x83, 0xed, 0x20]);
    }
    true
}

/// Calls with the same operand layout share a dispatch sequence within a
/// chunk. Only the cache address and bytecode pc vary between these sites.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct CallShape {
    argc: u16,
    method: bool,
    discard: bool,
}

fn emit_call_stub(
    a: &mut Asm,
    layout: &crate::value::JitLayout,
    ilayout: &crate::interpreter::InterpLayout,
    shape: CallShape,
    [plain, receiver, checked, done, unwind]: [usize; 5],
    code_unit_stub: &mut Option<usize>,
) {
    use crate::bytecode::{CallIc, CALL_IC_EPOCH, CALL_IC_WAYS};
    let offsets = [
        layout.gc_data_off,
        std::mem::offset_of!(CallIc, callee),
        std::mem::offset_of!(CallIc, epoch),
        std::mem::offset_of!(CallIc, global_env),
        std::mem::size_of::<std::cell::Cell<CallIc>>(),
        std::mem::offset_of!(super::JitCtx, genv),
    ];
    let CallShape {
        argc,
        method,
        discard,
    } = shape;
    let slow = a.label();
    // Align for helper calls. Both exits return through the site's call
    // instruction, including exceptions, so the native stack stays balanced.
    // Save the static caller frame in the alignment slot. Intrinsics
    // ignore it, and only a direct hit consumes it.
    a.bytes(&[0x52]); // push rdx
    let [data, callee, epoch, realm, stride, genv] = offsets.map(|v| v as i32);
    let callee_slot = -(i32::from(argc) + 1) * 16;
    a.cmp_byte_r13(callee_slot, 8);
    a.jcc(0x85, slow);
    a.mem(&[0x4d, 0x8b], 0x8d, callee_slot + 8); // r9=stored callee RcBox
    a.bytes(&[0x49, 0x81, 0xc1]); // convert to Rc::as_ptr identity
    a.bytes(&data.to_le_bytes());
    a.bytes(&[0x48, 0xb8]);
    a.bytes(&(&CALL_IC_EPOCH as *const _ as u64).to_le_bytes());
    a.bytes(&[0x8b, 0x08]); // ecx=live epoch (aligned atomic load on x64)
    a.bytes(&[0x4d, 0x8b, 0x9c, 0x24]); // r11=ctx.genv
    a.bytes(&genv.to_le_bytes());
    let probe = a.label();
    let next = a.label();
    let hit = a.label();
    a.bind(probe);
    a.bytes(&[0x4d, 0x3b, 0x88]); // callee identity
    a.bytes(&callee.to_le_bytes());
    a.jcc(0x85, next);
    a.bytes(&[0x41, 0x3b, 0x88]); // epoch
    a.bytes(&epoch.to_le_bytes());
    a.jcc(0x85, next);
    a.bytes(&[0x4d, 0x3b, 0x98]); // realm
    a.bytes(&realm.to_le_bytes());
    a.jcc(0x84, hit);
    a.bind(next);
    a.bytes(&[0x49, 0x81, 0xc0]);
    a.bytes(&stride.to_le_bytes());
    // r10d starts with the pc. Count ways in the high half so a hit
    // already has the packed argument expected by jit_call_hit.
    a.bytes(&[0x41, 0x81, 0xc2, 0, 0, 1, 0]); // add r10d, 1<<16
    a.bytes(&[0x41, 0x81, 0xfa]);
    a.bytes(&((CALL_IC_WAYS as u32) << 16).to_le_bytes());
    a.jcc(0x82, probe);
    // The primary cursor now points just beyond CallSite.entries. Probe
    // one bounded set of identities, leaving way CALL_IC_WAYS in r10 so
    // a declined direct call takes the fully checked path.
    use crate::bytecode::CallSite;
    let overflow = std::mem::offset_of!(CallSite, overflow) as i32
        - std::mem::offset_of!(CallSite, entries) as i32
        - CALL_IC_WAYS as i32 * stride;
    a.mem(&[0x4d, 0x8b], 0x80, overflow); // r8 = optional table
    a.bytes(&[0x4d, 0x85, 0xc0]);
    a.jcc(0x84, slow);
    a.bytes(&[0x44, 0x89, 0xc8, 0x44, 0x89, 0xca]); // eax = edx = identity low word
    a.bytes(&[0xc1, 0xe8, 4, 0xc1, 0xea, 13, 0x31, 0xd0, 0x25]);
    a.bytes(&((CallSite::SETS - 1) as u32).to_le_bytes());
    a.bytes(&[0x69, 0xc0]);
    a.bytes(&(stride * CallSite::WAYS as i32).to_le_bytes());
    a.bytes(&[0x49, 0x01, 0xc0]); // r8 += set offset
    let validate = a.label();
    for way in 0..CallSite::WAYS {
        a.mem(&[0x4d, 0x3b], 0x88, callee);
        if way + 1 == CallSite::WAYS {
            a.jcc(0x85, slow);
        } else {
            a.jcc(0x84, validate);
            a.bytes(&[0x49, 0x81, 0xc0]);
            a.bytes(&stride.to_le_bytes());
        }
    }
    a.bind(validate);
    a.mem(&[0x41, 0x3b], 0x88, epoch);
    a.jcc(0x85, slow);
    a.mem(&[0x4d, 0x3b], 0x98, realm);
    a.jcc(0x84, hit);
    a.bind(slow);
    a.bytes(&[0x45, 0x0f, 0xb7, 0xd2]); // movzx r10d,r10w
    a.helper_spflag_r10(H_CALL, unwind);
    a.jmp(done);
    a.bind(hit);
    if argc <= 4 {
        numeric_call::dispatch(a, argc, method, done);
    }
    direct::dispatch(a, if method { receiver } else { plain }, argc);
    if let Ok(strong) = i32::try_from(layout.rc_strong_off) {
        if argc == 0 && ilayout.valid {
            fast_paths::random(a, strong, method, ilayout, done);
        }
        if argc == 1 {
            scalar_builtin::emit(a, method, checked, done);
        }
        if argc == 1 || argc == 2 {
            fast_paths::math(a, argc, strong, ilayout, method, done);
        }
        if argc == 1
            && method
            && ilayout.valid
            && i32::try_from(ilayout.depth).is_ok()
            && i32::try_from(ilayout.gc_tick).is_ok()
        {
            let stub = *code_unit_stub.get_or_insert_with(|| a.label());
            fast_paths::code_unit(a, stub, done);
        }
    }
    if method {
        fast_paths::builtin(a, argc, discard, done, unwind);
    }
    a.jmp(checked);
}

pub(super) fn compile(
    chunk: &Chunk,
    layout: &crate::value::JitLayout,
    ilayout: &crate::interpreter::InterpLayout,
) -> Option<JitCode> {
    let (max_stack, probes, last_uses) = prepare(chunk, layout, ilayout)?;
    let image = emit_code(
        &Source::Live(chunk),
        &last_uses,
        layout,
        ilayout,
        probes.as_deref().map(PropProbes::addresses),
    );
    install(image, max_stack, probes)
}

fn prepare(
    chunk: &Chunk,
    layout: &crate::value::JitLayout,
    ilayout: &crate::interpreter::InterpLayout,
) -> Option<(usize, Option<Rc<PropProbes>>, LastUses)> {
    let ops = chunk.jit_ops();
    if ops.is_empty()
        || ops.len() > u32::MAX as usize
        || ops.iter().any(|o| matches!(o, Op::Await | Op::Yield))
    {
        return None;
    }
    let cfg = crate::jit_ir::Cfg::build(chunk).ok()?;
    let max_stack = cfg.jit_stack_capacity();
    if let Ok(pattern) = std::env::var("LUMEN_JIT_DUMP") {
        let names = chunk.jit_slot_names();
        if names.iter().any(|s| s.contains(&pattern)) {
            eprintln!("[jit-x64] {names:?} {ops:?}");
        }
    }
    let prop_probes = ops
        .iter()
        .any(|op| {
            matches!(
                op,
                Op::Call(..)
                    | Op::CallWithThis(..)
                    | Op::GetMethod(..)
                    | Op::SetPropThisDrop(..)
                    | Op::SetPropLocalDrop(..)
                    | Op::SetProp(..)
                    | Op::SetPropDrop(..)
                    | Op::AppendProp(..)
                    | Op::GetProp(..)
                    | Op::GetPropThis(..)
                    | Op::GetPropLocal(..)
                    | Op::UpdateNameCached(..)
                    | Op::StoreNameCached(..)
                    | Op::LoadName(..)
                    | Op::LoadNameForCall(..)
            )
        })
        .then(|| PropProbes::for_layout(layout, ilayout))
        .flatten();
    Some((max_stack, prop_probes, LastUses::build(chunk, &cfg)))
}

struct Image {
    array_guards: array_loop::Pins,
    numeric_offset: Option<usize>,
    code: Vec<u8>,
    pc_offsets: Vec<u32>,
    needs_global: bool,
}

fn emit_code(
    chunk: &Source<'_>,
    last_uses: &LastUses,
    layout: &crate::value::JitLayout,
    ilayout: &crate::interpreter::InterpLayout,
    prop_probes: Option<ProbeAddresses>,
) -> Image {
    let ops = chunk.jit_ops();
    let mut a = Asm::new();
    let pcs: Vec<_> = (0..ops.len()).map(|_| a.label()).collect();
    let unwind = a.label();
    let interrupt = a.label();
    let ret_ok = a.label();
    let ret_throw = a.label();
    let rc_ok = layout.valid && layout.rc_strong_off <= i32::MAX as usize;
    let rc_strong = layout.rc_strong_off as i32;

    // Preserve five registers so the stack is 16-byte aligned at every helper call.
    a.bytes(&[
        0x55, // push rbp
        0x48, 0x89, 0xe5, // mov rbp,rsp
        0x41, 0x54, // push r12
        0x41, 0x55, // push r13
        0x41, 0x56, // push r14
        0x41, 0x57, // push r15
    ]);
    a.bytes(&[0x49, 0x89, 0xfc]); // r12 = rdi (ctx)
    a.bytes(&[
        0x4d, 0x8b, 0x34, 0x24, // r14 = [r12] (helpers)
        0x4d, 0x8b, 0x6c, 0x24, 0x08, // r13 = [r12+8] (sp)
        0x4d, 0x8b, 0x7c, 0x24, 0x18, // r15 = [r12+24] (slots)
    ]);

    let polls = super::poll_sites(ops, ilayout.interruptible);
    if ilayout.interruptible {
        a.helper_spflag(super::H_POLL, 0, unwind);
    }
    if crate::bytecode::literal_factory::candidate(ops) {
        #[cfg(not(windows))]
        a.bytes(&[0x4c, 0x89, 0xe7]);
        #[cfg(windows)]
        a.bytes(&[0x48, 0x83, 0xec, 32, 0x4c, 0x89, 0xe1]);
        a.bytes(&[0x48, 0xb8]);
        a.bytes(&(crate::bytecode::literal_factory::enter as *const () as usize).to_le_bytes());
        a.bytes(&[0xff, 0xd0]);
        #[cfg(windows)]
        a.bytes(&[0x48, 0x83, 0xc4, 32]);
        a.bytes(&[0x85, 0xc0]);
        a.jcc(0x85, ret_ok);
    }
    if layout.valid {
        ssa::function(&mut a, chunk, &pcs, layout);
    }
    // Keep helper calls off the hot fall-through path. The slow arm
    // resumes at the same bytecode boundary as an inline successful op.
    let mut cold = Vec::new();
    let mut retries = Vec::new();
    let mut decode_stub = None;
    let mut calls = std::collections::BTreeMap::new();
    let mut element_stub = None;
    let mut string_element_stub = None;
    let mut borrowed_element_stub = None;
    let integer_entry = prop_probe_offsets(layout).map(|_| (a.label(), rc_strong));
    let mut primitive_edges = Vec::new();
    let mut scalar_read_stub = None;
    let mut typed_store_stub = None;
    let mut code_unit_stub = None;
    let mut predicates = predicates::Stubs::default();
    let mut array_guards = Vec::new();
    let mut back_edges = vec![None; ops.len()];
    let mut leaders = vec![false; ops.len()];
    let mut loop_resume = pcs.clone();
    for (pc, op) in ops.iter().enumerate() {
        if let Op::Jump(head) | Op::JumpIfFalse(head) = *op {
            leaders[head as usize] = true;
        }
        if let Op::Jump(head) = *op {
            if (head as usize) < pc {
                back_edges[head as usize] = Some(pc);
            }
        }
    }
    let output_head = trace::candidate(ops);
    let mut pc_offsets = Vec::with_capacity(ops.len());
    let mut classifier_end = 0;
    let mut switch_end = 0;
    let mut field_run_end = 0;
    let mut string_call_end = 0;
    let mut scalar_end = 0;
    let mut expr_end = 0;
    let mut region_end = 0;
    let mut indexed_end = 0;
    let mut assignment_end = 0;
    let mut effects_end = 0;
    for (pc, op) in ops.iter().enumerate() {
        // Enter only on fallthrough. Backedges and exits still target the original body.
        if back_edges[pc].is_some() {
            if let Some(end) = crate::bytecode::string_fold::candidate(ops, pc) {
                a.bytes(&[0x4c, 0x89, 0xe7, 0xbe]);
                a.bytes(&(pc as u32).to_le_bytes());
                a.bytes(&[0x4c, 0x89, 0xea, 0x48, 0xb8]);
                a.bytes(&(crate::bytecode::string_fold::enter as *const () as usize).to_le_bytes());
                a.bytes(&[0xff, 0xd0, 0x85, 0xc0]);
                a.jcc(0x88, interrupt); // negative: stopped before commit
                a.jcc(0x85, pcs[end]);
            }
        }
        if let Some(end) = back_edges[pc]
            .filter(|_| !ilayout.interruptible)
            .and_then(|jump| trace::counted::candidate(ops, pc, jump))
        {
            a.bytes(&[0x4c, 0x89, 0xe7, 0xbe]);
            a.bytes(&(pc as u32).to_le_bytes());
            a.bytes(&[0x4c, 0x89, 0xea, 0x48, 0xb8]);
            a.bytes(&(trace::counted::enter as *const () as usize).to_le_bytes());
            a.bytes(&[0xff, 0xd0, 0x85, 0xc0]);
            a.jcc(0x85, pcs[end]);
        }
        if output_head == Some(pc) {
            a.bytes(&[0x4c, 0x89, 0xe7, 0xbe]);
            a.bytes(&(pc as u32).to_le_bytes());
            a.bytes(&[0x4c, 0x89, 0xea, 0x48, 0xb8]);
            a.bytes(&(trace::enter as *const () as usize).to_le_bytes());
            a.bytes(&[0xff, 0xd0, 0x85, 0xc0]);
            a.jcc(0x85, ret_ok);
        }
        a.bind(pcs[pc]);
        pc_offsets.push(a.code.len() as u32);
        if polls[pc] {
            a.helper_spflag(super::H_POLL, pc as u32, unwind);
        }
        if let Some(end) = crate::bytecode::region::candidate(ops, pc) {
            let miss = a.label();
            a.bytes(&[0x4c, 0x89, 0xe7, 0xbe]);
            a.bytes(&(pc as u32).to_le_bytes());
            a.bytes(&[0x4c, 0x89, 0xea, 0x48, 0xb8]);
            a.bytes(&(crate::bytecode::region::enter as *const () as usize).to_le_bytes());
            a.bytes(&[0xff, 0xd0, 0x85, 0xc0]);
            a.jcc(0x84, miss);
            a.add_sp(16);
            a.jmp(pcs[end]);
            a.bind(miss);
        }
        if !ilayout.interruptible && pc == 0 {
            array_loop::nested::prefix(&mut a, chunk, &pcs, &mut array_guards);
        }
        if !ilayout.interruptible && matches!(op, Op::GetIter) {
            array_loop::pair::emit(&mut a, chunk, &pcs, pc, &mut array_guards);
        }
        if polls[pc] && back_edges[pc].is_some() {
            // A bounded search returns to the ordinary header. Controlled
            // backedges target pcs[pc], including its cancellation poll.
            if search::emit(&mut a, chunk, pc) {
                a.helper_spflag(super::H_POLL, pc as u32, unwind);
            }
        }
        if let Some(jump) = back_edges[pc].filter(|_| !ilayout.interruptible) {
            if bigint_loop::emit(&mut a, chunk, pc, jump)
                || search::emit(&mut a, chunk, pc)
                || range_fill::emit(&mut a, chunk, pc, jump)
                || super::kernels::mutation_loop(&mut a, chunk, pc, jump)
            {
                let resume = a.label();
                a.bind(resume);
                loop_resume[pc] = resume;
            }
            let _emitted =
                array_loop::emit(&mut a, chunk, layout, &pcs, pc, jump, &mut array_guards);
            if _emitted
                && matches!(
                    array_guards.last().map(Box::as_ref),
                    Some(array_loop::Guards::Affine(g)) if g.probe_once()
                )
            {
                let resume = a.label();
                a.bind(resume);
                loop_resume[pc] = resume;
            }
            if _emitted
                && matches!(
                    array_guards.last().map(Box::as_ref),
                    Some(array_loop::Guards::Indexed(_))
                )
            {
                // The indexed kernel guards every scalar at the header, including
                // temporaries assigned before use. Its first iteration may run
                // as ordinary bytecode to warm those slots. Moving a last read
                // would clear the slot and defeat every subsequent entry.
                indexed_end = jump;
            }
            if _emitted
                && matches!(
                    array_guards.last().map(Box::as_ref),
                    Some(
                        array_loop::Guards::Nested(_)
                            | array_loop::Guards::Dense(_)
                            | array_loop::Guards::Rect(_)
                    )
                )
            {
                // External branches still enter through the transaction guards.
                // On a miss, backward jumps stay in the original loop.
                let resume = a.label();
                a.bind(resume);
                loop_resume[pc] = resume;
            }
        }
        if pc >= effects_end && matches!(op, Op::LoadThis | Op::GetPropThis(..)) {
            effects_end = numeric_call::block(&mut a, chunk, layout, &pcs, pc);
        }
        if matches!(op, Op::LoadThis | Op::LoadLocal(_)) {
            match ops.get(pc + 1) {
                Some(Op::Dup) => field_math::compound(&mut a, chunk, layout, &pcs, pc),
                Some(Op::UpdateProp(..)) => field_math::update(&mut a, chunk, layout, &pcs, pc),
                _ => {}
            }
        }
        if rc_ok
            && matches!(op, Op::LoadThis | Op::LoadLocal(_))
            && matches!(ops.get(pc + 1), Some(Op::GetMethod(..)))
        {
            getter::emit(
                &mut a,
                chunk,
                layout,
                &pcs,
                pc,
                &mut element_stub,
                prop_probes.map(|p| p[6]),
            );
        }
        if pc >= field_run_end && matches!(op, Op::LoadLocal(_) | Op::Const(_) | Op::Undef) {
            if let Some(end) = crate::bytecode::field_run::candidate(ops, pc) {
                field_run_end = end;
                let cache = chunk.site(pc + 1).cache;
                if cache != 0 {
                    let miss = a.label();
                    // Keep overwrites on the existing machine-code store path.
                    a.bytes(&[0x48, 0xb8]);
                    a.bytes(&cache.to_le_bytes());
                    a.mem(&[0x80], 0xb8, crate::bytecode::IC_OFF_DEPTH as i32);
                    a.bytes(&[crate::bytecode::IC_CREATE]);
                    a.jcc(0x85, miss);
                    a.bytes(&[0x4c, 0x89, 0xe7, 0xbe]); // rdi=ctx, esi=pc
                    a.bytes(&(pc as u32).to_le_bytes());
                    a.bytes(&[0xba]);
                    a.bytes(&(((end - pc) / 2) as u32).to_le_bytes());
                    a.bytes(&[0x48, 0xb8]);
                    a.bytes(&(enter_fields as *const () as usize).to_le_bytes());
                    a.bytes(&[0xff, 0xd0, 0x85, 0xc0]);
                    a.jcc(0x85, pcs[end]);
                    a.bind(miss);
                }
            }
        }
        if !ilayout.interruptible
            && matches!(
                op,
                Op::GetPropThis(..) | Op::GetPropLocal(..) | Op::LoadLocal(_)
            )
        {
            if let Some(probes) = prop_probes.as_ref() {
                predicates::identity(&mut a, chunk, &pcs, pc, probes);
            }
        }
        if pc >= classifier_end && !ilayout.interruptible && matches!(op, Op::LoadNameForCall(..)) {
            if let Some(entries) = prop_probes {
                if let Some(end) =
                    numeric_call::classify::named(&mut a, chunk, layout, &pcs, pc, entries[6])
                {
                    classifier_end = end;
                }
            }
        }
        if pc >= classifier_end && !ilayout.interruptible && matches!(op, Op::LoadLocal(_)) {
            if let Some(end) = numeric_call::classify::inline(&mut a, chunk, &pcs, pc) {
                classifier_end = end;
            }
        }
        if pc >= string_call_end
            && matches!(
                op,
                Op::GetPropThis(..) | Op::GetPropLocal(..) | Op::LoadLocal(_)
            )
        {
            if let Some(end) = string_call::emit(&mut a, chunk, layout, ilayout, &pcs, pc) {
                string_call_end = end;
            }
        }
        if matches!(op, Op::MakeRegExp(..)) {
            // LastUses excludes captured frames and catch edges. A failed
            // guard resumes at the literal, before any observable operation.
            let method = match &ops[pc + 1..] {
                [Op::StoreLocal(x), Op::LoadLocal(y), ..]
                    if x == y && last_uses.contains(pc + 2) =>
                {
                    pc + 3
                }
                _ => pc + 1,
            };
            if matches!(
                &ops[method..],
                [
                    Op::GetMethod(..),
                    Op::LoadLocal(_) | Op::Const(_) | Op::LoadName(..),
                    Op::CallWithThis(1, _),
                    _,
                    ..
                ]
            ) {
                a.bytes(&[0x4c, 0x89, 0xe7, 0xbe]); // rdi=ctx, esi=pc
                a.bytes(&(pc as u32).to_le_bytes());
                a.bytes(&[0x4c, 0x89, 0xea, 0x48, 0xb8]); // rdx=sp
                a.bytes(&(crate::bytecode::jit_literal_test as *const () as usize).to_le_bytes());
                a.bytes(&[0xff, 0xd0, 0x84, 0xc0]);
                let miss = a.label();
                a.jcc(0x84, miss);
                a.add_sp(16);
                a.jmp(pcs[method + 3]);
                a.bind(miss);
            }
        }
        if let Op::Const(k) = op {
            if matches!(ops.get(pc + 1), Some(Op::Mod)) && pc + 2 < pcs.len() {
                if let Some(bits) = chunk.jit_const_num(*k) {
                    fast_paths::constant_remainder(&mut a, f64::from_bits(bits), pcs[pc + 2]);
                }
            }
        }
        if pc >= assignment_end {
            if let Some(end) = numeric_store::emit(&mut a, chunk, layout, &pcs, pc).or_else(|| {
                field_copy::emit(&mut a, chunk, layout, &pcs, pc, &mut borrowed_element_stub)
            }) {
                assignment_end = end;
            }
        }
        // Give whole regions first refusal before fusing their condition.
        // A declined region leaves every original bytecode entry available.
        let region = match op {
            Op::LoadLocal(_) if !ilayout.interruptible => {
                super::regexp_exec_loop_exit(ops, pc).map(|e| (e, super::H_REGEXP_EXEC_LOOP))
            }
            Op::MakeRegExp(..) => super::regexp_literal_exec_exit(ops, pc)
                .map(|e| (e, super::H_REGEXP_LITERAL_EXEC_DISCARD)),
            _ => None,
        }
        .or_else(|| {
            super::regexp_literal_replace_exit(ops, pc)
                .map(|e| (e, super::H_REGEXP_LITERAL_REPLACE_DISCARD))
        })
        .or_else(|| {
            super::regexp_literal_match_exit(ops, pc)
                .map(|e| (e, super::H_REGEXP_LITERAL_MATCH_DISCARD))
        });
        if let Some((exit, helper)) = region.filter(|(exit, _)| *exit < pcs.len()) {
            a.call_helper_ptr(helper, pc as u32);
            a.bytes(&[0x83, 0xf8, 1]);
            a.jcc(0x84, pcs[exit]);
            a.bytes(&[0x83, 0xf8, 2]);
            a.jcc(0x84, unwind);
        }
        if pc >= scalar_end
            && matches!(
                op,
                Op::LoadName(..) | Op::LoadNameForCall(..) | Op::LoadLocal(_) | Op::Const(_)
            )
        {
            if let Some(entries) = prop_probes {
                if let Some(end) = scalar::emit(
                    &mut a,
                    chunk,
                    &pcs,
                    pc,
                    layout,
                    &leaders,
                    ilayout,
                    entries[6],
                    &mut scalar_read_stub,
                    &mut typed_store_stub,
                    None,
                ) {
                    scalar_end = end;
                }
            }
        }
        if pc >= expr_end {
            expr_end = numeric_expr::emit(
                &mut a,
                chunk,
                &pcs,
                pc,
                integer_entry,
                prop_probes.map(|p| p[6]),
            );
        }
        match op {
            Op::MakeObject(..) => a.helper_spflag(super::H_MAKE_OBJECT, pc as u32, unwind),
            Op::MakeArray(..) | Op::MakeConstArray(_) => {
                a.helper_spflag(super::H_MAKE_ARRAY, pc as u32, unwind)
            }
            Op::MakeRegExp(..) => a.helper_spflag(super::H_MAKE_REGEXP, pc as u32, unwind),
            Op::Const(k) if chunk.constant(*k).is_some() => {
                let (lo, hi) = chunk.constant(*k).unwrap();
                a.mov_pair_imm(lo, hi);
                a.store_pair_r13(0);
                a.add_sp(16);
            }
            Op::Const(_) if rc_ok && chunk.site(pc).cache != 0 => {
                a.bytes(&[0x48, 0xb8]);
                a.bytes(&chunk.site(pc).cache.to_le_bytes());
                a.bytes(&[0x48, 0x8b, 0x50, 8, 0xb8, 6, 0, 0, 0]);
                a.inc_strong_rdx(rc_strong);
                a.store_pair_r13(0);
                a.add_sp(16);
            }
            Op::Undef => {
                a.bytes(&[0x31, 0xc0, 0x31, 0xd2]); // zero both Value words
                a.store_pair_r13(0);
                a.add_sp(16);
            }
            Op::LoadClosureName(_, _, _, call) if rc_ok => {
                if let Some(read) = chunk.closure_read(pc) {
                    let slow = a.label();
                    let done = a.label();
                    read.emit(&mut a, layout, *call, slow);
                    cold.push((slow, done, H_EXEC, pc as u32));
                    a.bind(done);
                } else {
                    a.helper_spflag(H_EXEC, pc as u32, unwind);
                }
            }
            Op::LoadCap(_) | Op::StoreCap(_) | Op::StoreCapInit(_) if rc_ok => {
                if let Some(offset) = chunk.site(pc).capture {
                    let slow = a.label();
                    let done = a.label();
                    names::capture(&mut a, layout, offset, *op, slow);
                    cold.push((slow, done, H_EXEC, pc as u32));
                    a.bind(done);
                } else {
                    a.helper_spflag(H_EXEC, pc as u32, unwind);
                }
            }
            Op::LoadName(_, cache) | Op::LoadNameForCall(_, cache) => {
                let done = a.label();
                let for_call = matches!(op, Op::LoadNameForCall(..));
                if let Some(entries) = prop_probes {
                    if !for_call && matches!(ops.get(pc + 1), Some(Op::GetMethod(..))) {
                        math_expr::emit(&mut a, chunk, layout, ilayout, pc, entries[6], &pcs);
                    }
                    if rc_ok && !for_call {
                        names::read_field(&mut a, chunk, layout, &pcs, pc, entries[6]);
                    }
                    names::load(&mut a, chunk.site(pc).cache, entries[4], for_call, done);
                }
                // Even cold sites can acquire a deep path after compilation.
                // Encode the cache index directly and leave full dispatch out of line.
                if *cache <= u32::MAX >> 1 {
                    let slow = a.label();
                    let packed = (*cache << 1) | u32::from(for_call);
                    a.call_helper_ptr(super::H_PROBE_OUTER, packed);
                    a.bytes(&[0x48, 0x85, 0xc0]); // test rax,rax
                    a.jcc(0x84, slow);
                    a.bytes(&[0x49, 0x89, 0xc5]); // r13 = new sp
                    cold.push((slow, done, H_EXEC, pc as u32));
                } else {
                    a.helper_spflag(super::H_LOAD_CACHED_NAME, pc as u32, unwind);
                }
                a.bind(done);
            }
            Op::UpdateNameCached(..) | Op::StoreNameCached(..) => {
                let done = a.label();
                let slow = a.label();
                if let Some(entries) = prop_probes {
                    let index = if matches!(op, Op::StoreNameCached(..)) {
                        7
                    } else {
                        5
                    };
                    names::write(
                        &mut a,
                        chunk.site(pc).cache,
                        entries[index],
                        *op,
                        slow,
                        done,
                    );
                }
                a.bind(slow);
                a.helper_spflag(H_EXEC, pc as u32, unwind);
                a.bind(done);
            }
            Op::LoadThis if rc_ok => {
                let slow = a.label();
                let copy = a.label();
                let done = a.label();
                a.bytes(&[0x49, 0x8b, 0x4c, 0x24, 0x30]); // rcx=ctx.this_raw
                a.bytes(&[0x48, 0x8b, 0x01, 0x48, 0x8b, 0x51, 8]);
                a.bytes(&[0x3c, 5]);
                a.jcc(0x84, slow);
                a.jcc(0x82, copy);
                a.inc_strong_rdx(rc_strong);
                a.bind(copy);
                a.store_pair_r13(0);
                a.add_sp(16);
                cold.push((slow, done, H_EXEC, pc as u32));
                a.bind(done);
            }
            Op::ResetSlots(first, count) if *count <= 8 => {
                // Inline temporaries are dead. A partial clear is safe on a
                // later miss because the helper sees Undefined in cleared slots.
                let slow = a.label();
                let done = a.label();
                for n in 0..*count {
                    let off = (i32::from(*first) + i32::from(n)) * 16;
                    a.bytes(&[0x41, 0x80, 0xbf]);
                    a.bytes(&off.to_le_bytes());
                    a.bytes(&[5]);
                    if rc_ok {
                        let clear = a.label();
                        a.jcc(0x82, clear);
                        a.jcc(0x84, slow); // BigInt
                        a.bytes(&[0x49, 0x8b, 0x97]);
                        a.bytes(&(off + 8).to_le_bytes());
                        a.bytes(&[0x48, 0x83, 0xba]);
                        a.bytes(&rc_strong.to_le_bytes());
                        a.bytes(&[1]);
                        a.jcc(0x86, slow);
                        a.bytes(&[0x48, 0xff, 0x8a]);
                        a.bytes(&rc_strong.to_le_bytes());
                        a.bind(clear);
                    } else {
                        a.jcc(0x83, slow);
                    }
                    a.bytes(&[0x41, 0xc6, 0x87]);
                    a.bytes(&off.to_le_bytes());
                    a.bytes(&[0]);
                }
                cold.push((slow, done, H_EXEC, pc as u32));
                a.bind(done);
            }
            Op::LoadLocal(slot) => {
                if chunk.site(pc).forward_args {
                    arguments::emit(&mut a, &pcs, pc, unwind);
                }
                let slow = a.label();
                let copy = a.label();
                let off = i32::from(*slot) * 16;
                if pc >= switch_end {
                    switch_end = switch::emit(&mut a, chunk, &pcs, pc, slow);
                }
                // A fused predicate miss can still use the ordinary inline load.
                let load = a.label();
                predicates::local_branch(&mut a, chunk, layout, &pcs, pc, off, load);
                a.bind(load);
                a.load_pair_r15(off);
                a.bytes(&[0x3c, 1]); // cmp al, Empty
                a.jcc(0x84, slow);
                if pc >= indexed_end && last_uses.contains(pc) {
                    // Move the complete Value, including BigInt, only after the TDZ check.
                    // No helper or safepoint can observe the transfer in progress.
                    a.mem(&[0x41, 0xc6], 0x87, off);
                    a.bytes(&[0]); // Undefined
                } else if rc_ok {
                    a.bytes(&[0x3c, 5]);
                    a.jcc(0x82, copy);
                    a.inc_strong_rdx(rc_strong);
                } else {
                    a.bytes(&[0x3c, 5]);
                    a.jcc(0x83, slow);
                }
                a.bind(copy);
                a.store_pair_r13(0);
                a.add_sp(16);
                let exit = a.label();
                cold.push((slow, exit, H_EXEC, pc as u32));
                a.bind(exit);
            }
            Op::StoreLocal(slot) if last_uses.initial_store(pc) => {
                a.load_pair_r13(-16);
                a.store_pair_r15(i32::from(*slot) * 16);
                a.add_sp(-16);
            }
            Op::StoreLocal(slot) | Op::Tdz(slot) => {
                let slow = a.label();
                let commit = a.label();
                let exit = a.label();
                let off = i32::from(*slot) * 16;
                a.mem(&[0x41, 0x80], 0xbf, off);
                a.bytes(&[5]);
                if rc_ok {
                    a.jcc(0x82, commit);
                    a.jcc(0x84, slow);
                    a.mem(&[0x49, 0x8b], 0x97, off + 8);
                    a.guard_dec_strong_rdx(rc_strong, slow);
                } else {
                    a.jcc(0x83, slow);
                }
                a.bind(commit);
                if matches!(op, Op::Tdz(_)) {
                    // The old slot has been released just as for StoreLocal.
                    // Empty has no payload and consumes no stack operand.
                    a.mem(&[0x41, 0xc6], 0x87, off);
                    a.bytes(&[1]);
                } else {
                    a.load_pair_r13(-16); // move, including refcounted values
                    a.store_pair_r15(off);
                    a.add_sp(-16);
                }
                cold.push((slow, exit, H_EXEC, pc as u32));
                a.bind(exit);
            }
            Op::Pop => {
                let slow = a.label();
                let commit = a.label();
                let exit = a.label();
                a.mem(&[0x41, 0x80], 0xbd, -16);
                a.bytes(&[5]);
                if rc_ok {
                    a.jcc(0x82, commit);
                    a.jcc(0x84, slow);
                    a.mem(&[0x49, 0x8b], 0x95, -8);
                    a.guard_dec_strong_rdx(rc_strong, slow);
                } else {
                    a.jcc(0x83, slow);
                }
                a.bind(commit);
                a.add_sp(-16);
                cold.push((slow, exit, H_EXEC, pc as u32));
                a.bind(exit);
            }
            Op::Dup => {
                let slow = a.label();
                let copy = a.label();
                let exit = a.label();
                a.load_byte_r13(-16);
                if rc_ok {
                    a.bytes(&[0x83, 0xf8, 0x05]);
                    a.jcc(0x84, slow);
                    a.bytes(&[0x83, 0xf8, 0x06]);
                    a.jcc(0x82, copy);
                    a.load_pair_r13(-16);
                    a.inc_strong_rdx(rc_strong);
                    a.jmp(copy);
                } else {
                    a.bytes(&[0x83, 0xf8, 0x04]);
                    a.jcc(0x87, slow);
                }
                a.bind(copy);
                a.load_pair_r13(-16);
                a.store_pair_r13(0);
                a.add_sp(16);
                cold.push((slow, exit, H_EXEC, pc as u32));
                a.bind(exit);
            }
            Op::Mod if std::env::var_os("LUMEN_JIT_NO_MOD_FAST").is_none() => {
                let slow = a.label();
                let done = a.label();
                for offset in [-32, -16] {
                    a.cmp_byte_r13(offset, 4);
                    a.jcc(0x85, slow);
                }
                // Both ABIs pass the two doubles in xmm0/xmm1. Only the
                // Number case can bypass ToNumeric and the generic decoder.
                a.mem(&[0xf2, 0x41, 0x0f, 0x10], 0x85, -24);
                a.mem(&[0xf2, 0x41, 0x0f, 0x10], 0x8d, -8);
                a.bytes(&[0x48, 0xb8]);
                a.bytes(&(crate::bytecode::jit_mod_num as *const () as usize).to_le_bytes());
                #[cfg(target_os = "windows")]
                a.bytes(&[0x48, 0x83, 0xec, 0x20]); // shadow space
                a.bytes(&[0xff, 0xd0]); // call rax
                #[cfg(target_os = "windows")]
                a.bytes(&[0x48, 0x83, 0xc4, 0x20]);
                a.mem(&[0xf2, 0x41, 0x0f, 0x11], 0x85, -24);
                a.add_sp(-16);
                cold.push((slow, done, H_EXEC, pc as u32));
                a.bind(done);
            }
            Op::Add | Op::Sub | Op::Mul | Op::Div => {
                let slow = a.label();
                let done = a.label();
                a.cmp_byte_r13(-32, 4);
                a.jcc(0x85, slow);
                a.cmp_byte_r13(-16, 4);
                a.jcc(0x85, slow);
                a.bytes(&[0xf2, 0x41, 0x0f, 0x10, 0x85]);
                a.bytes(&(-24i32).to_le_bytes()); // xmm0=lhs
                let opcode = match op {
                    Op::Add => 0x58,
                    Op::Sub => 0x5c,
                    Op::Mul => 0x59,
                    _ => 0x5e,
                };
                a.bytes(&[0xf2, 0x41, 0x0f, opcode, 0x85]);
                a.bytes(&(-8i32).to_le_bytes()); // xmm0 op=rhs
                a.bytes(&[0xf2, 0x41, 0x0f, 0x11, 0x85]);
                a.bytes(&(-24i32).to_le_bytes()); // keep lhs Number tag
                a.add_sp(-16);
                let helper = if matches!(op, Op::Add) {
                    H_ADD_STRINGS
                } else {
                    H_EXEC
                };
                cold.push((slow, done, helper, pc as u32));
                a.bind(done);
            }
            Op::Neg | Op::Plus => {
                let slow = a.label();
                let done = a.label();
                a.cmp_byte_r13(-16, 4);
                a.jcc(0x85, slow);
                if matches!(op, Op::Neg) {
                    a.bytes(&[0x48, 0xb8]);
                    a.bytes(&(1u64 << 63).to_le_bytes());
                    a.bytes(&[0x49, 0x31, 0x85]); // xor payload sign bit
                    a.bytes(&(-8i32).to_le_bytes());
                }
                cold.push((slow, done, H_EXEC, pc as u32));
                a.bind(done);
            }
            Op::UpdateLocal(slot, kind) => {
                let slow = a.label();
                let done = a.label();
                let off = i32::from(*slot) * 16;
                a.load_byte_r15(off);
                a.bytes(&[0x83, 0xf8, 4]);
                a.jcc(0x85, slow); // TDZ, BigInt and coercion stay checked.
                if matches!(kind, UpdKind::PostInc | UpdKind::PostDec) {
                    a.load_pair_r15(off);
                    a.store_pair_r13(0);
                    a.add_sp(16);
                }
                a.bytes(&[0xf2, 0x41, 0x0f, 0x10, 0x87]);
                a.bytes(&(off + 8).to_le_bytes()); // xmm0=old
                // Legacy CVTSI2SD preserves the upper lane. Break its false
                // dependency on the last expression before updating a loop index.
                a.bytes(&[0x66, 0x0f, 0x57, 0xc9]); // xorpd xmm1,xmm1
                a.bytes(&[0xb8, 1, 0, 0, 0, 0xf2, 0x0f, 0x2a, 0xc8]); // xmm1=1
                a.bytes(&[
                    0xf2,
                    0x0f,
                    match kind {
                        UpdKind::PreInc | UpdKind::PostInc | UpdKind::IncDiscard => 0x58,
                        _ => 0x5c,
                    },
                    0xc1,
                ]); // addsd/subsd xmm0,xmm1
                a.bytes(&[0xf2, 0x41, 0x0f, 0x11, 0x87]);
                a.bytes(&(off + 8).to_le_bytes());
                if matches!(kind, UpdKind::PreInc | UpdKind::PreDec) {
                    a.load_pair_r15(off);
                    a.store_pair_r13(0);
                    a.add_sp(16);
                }
                cold.push((slow, done, H_EXEC, pc as u32));
                a.bind(done);
            }
            Op::Typeof if rc_ok && rc_strong == 0 => {
                if let (
                    Some(tag),
                    [Op::Const(_), cmp @ (Op::EqEq | Op::NotEq | Op::StrictEq | Op::StrictNotEq), _, ..],
                ) = (chunk.site(pc).typeof_tag, &ops[pc + 1..])
                {
                    let slow = a.label();
                    predicates::typeof_stack(&mut a, tag, *cmp, pcs[pc + 3], slow);
                    a.bind(slow);
                }
                a.helper_spflag(H_EXEC, pc as u32, unwind);
            }
            Op::EqEq | Op::StrictEq | Op::NotEq | Op::StrictNotEq if rc_ok => {
                let slow = a.label();
                let done = a.label();
                predicates.compare(&mut a, *op, 0, slow);
                predicates::finish(&mut a, ops, &pcs, pc, done);
                a.bind(slow);
                let helper = if matches!(op, Op::StrictEq | Op::StrictNotEq) {
                    super::H_STRICT_EQ
                } else {
                    H_EXEC
                };
                a.helper_spflag(helper, pc as u32, unwind);
                a.bind(done);
            }
            Op::InstanceOf(_) => {
                let slow = a.label();
                let done = a.label();
                predicates.compare(&mut a, *op, chunk.site(pc).cache, slow);
                predicates::finish(&mut a, ops, &pcs, pc, done);
                a.bind(slow);
                a.helper_spflag(super::H_INSTANCEOF, pc as u32, unwind);
                a.bind(done);
            }
            Op::Not => {
                if let [Op::JumpIfFalse(t), _, ..] = &ops[pc + 1..] {
                    predicates.truthy(&mut a, true);
                    a.bytes(&[0x85, 0xd2]);
                    a.jcc(0x85, pcs[*t as usize]);
                    a.jmp(pcs[pc + 2]);
                    continue;
                }
                let slow = a.label();
                let done = a.label();
                a.cmp_byte_r13(-16, 3);
                a.jcc(0x85, slow);
                a.bytes(&[0x41, 0x80, 0x75, 0xf1, 1]); // invert Boolean payload
                a.jmp(done);
                a.bind(slow);
                predicates.truthy(&mut a, true);
                a.bytes(&[0x83, 0xf2, 1, 0xc1, 0xe2, 8, 0x8d, 0x42, 3, 0x31, 0xd2]);
                a.store_pair_r13(0);
                a.add_sp(16);
                a.bind(done);
            }
            Op::ToPropKey | Op::ToPropKeyLocal(_) => {
                let done = a.label();
                a.cmp_byte_r13(-16, 4);
                a.jcc(0x84, done);
                a.cmp_byte_r13(-16, 6);
                a.jcc(0x84, done);
                a.helper_spflag(H_EXEC, pc as u32, unwind);
                a.bind(done);
            }
            Op::UpdateProp(_, _, kind) => {
                let slow = a.label();
                let done = a.label();
                if fast_paths::update(&mut a, layout, chunk.site(pc).cache, *kind, slow) {
                    a.jmp(done);
                }
                a.bind(slow);
                a.helper_spflag(H_EXEC, pc as u32, unwind);
                a.bind(done);
            }
            Op::Lt | Op::Gt | Op::Le | Op::Ge => {
                let slow = a.label();
                let done = a.label();
                a.load_byte_r13(-32);
                a.bytes(&[0x83, 0xf8, 0x04]);
                a.jcc(0x85, slow);
                a.load_byte_r13(-16);
                a.bytes(&[0x83, 0xf8, 0x04]);
                a.jcc(0x85, slow);
                let (setcc, reject_unordered) = match op {
                    Op::Lt => (0x92, true),
                    Op::Gt => (0x97, false),
                    Op::Le => (0x96, true),
                    _ => (0x93, false),
                };
                a.numeric_compare(setcc, reject_unordered);
                cold.push((slow, done, H_EXEC, pc as u32));
                a.bind(done);
            }
            Op::BitAnd | Op::BitOr | Op::BitXor | Op::Shl | Op::Shr | Op::UShr => {
                let slow = a.label();
                let done = a.label();
                let convert = a.label();
                let apply = a.numeric_bitop(op, slow, convert);
                primitive_edges.push((convert, apply, slow));
                cold.push((slow, done, H_EXEC, pc as u32));
                a.bind(done);
            }
            Op::BitNot => {
                let slow = a.label();
                let done = a.label();
                a.cmp_byte_r13(-16, 4);
                a.jcc(0x85, slow);
                a.to_int32(-8, false, slow);
                a.bytes(&[0xf7, 0xd0, 0xf2, 0x0f, 0x2a, 0xc0]); // not eax; cvtsi2sd xmm0,eax
                a.bytes(&[0xf2, 0x41, 0x0f, 0x11, 0x85]);
                a.bytes(&(-8i32).to_le_bytes());
                cold.push((slow, done, H_EXEC, pc as u32));
                a.bind(done);
            }
            Op::Jump(target) => {
                if !ilayout.interruptible && (*target as usize) <= pc {
                    // mov rax, [r12 + JIT_CTX_INTERRUPT_OFF]; cmp byte ptr [rax], 0; jne interrupt
                    a.bytes(&[0x49, 0x8b, 0x84, 0x24]);
                    a.bytes(&(JIT_CTX_INTERRUPT_OFF as u32).to_le_bytes());
                    a.bytes(&[0x80, 0x38, 0x00]);
                    a.jcc(0x85, interrupt);
                    super::kernels::reductions::emit(&mut a, chunk, *target as usize, pc);
                    if super::loop_creates_objects(ops, *target as usize, pc) {
                        a.helper_spflag(super::H_POLL, pc as u32, unwind);
                    }
                }
                if !numeric_loop::emit(
                    &mut a,
                    chunk,
                    layout,
                    &pcs,
                    *target as usize,
                    pc,
                    ilayout.interruptible,
                    prop_probes.map(|p| p[5]),
                    prop_probes.map(|p| p[6]),
                    &mut scalar_read_stub,
                    &mut typed_store_stub,
                ) {
                    // Only the bounded numeric lowering can return to a controlled
                    // header poll. Other regions may loop internally without a poll.
                    if ilayout.interruptible {
                        a.jmp(pcs[*target as usize]);
                        continue;
                    }
                    if *target as usize >= region_end
                        && prop_probes.is_some_and(|p| {
                            scalar::region::emit(
                                &mut a,
                                chunk,
                                &pcs,
                                *target as usize,
                                pc,
                                layout,
                                &leaders,
                                ilayout,
                                p[6],
                                &mut scalar_read_stub,
                                &mut typed_store_stub,
                            )
                        })
                    {
                        region_end = pc + 1;
                        continue;
                    }
                    a.jmp(loop_resume[*target as usize]);
                }
            }
            Op::JumpIfFalse(target) => {
                predicates.truthy(&mut a, true);
                a.bytes(&[0x48, 0x85, 0xd2]);
                a.jcc(0x84, pcs[*target as usize]);
            }
            Op::JumpIfFalsePeek(target) | Op::JumpIfTruePeek(target) => {
                predicates.truthy(&mut a, false);
                a.bytes(&[0x48, 0x85, 0xd2]);
                a.jcc(
                    if matches!(op, Op::JumpIfFalsePeek(_)) {
                        0x84
                    } else {
                        0x85
                    },
                    pcs[*target as usize],
                );
            }
            Op::JumpIfNotNullishPeek(target) => {
                let nullish = a.label();
                a.cmp_byte_r13(-16, 0); // Undefined
                a.jcc(0x84, nullish);
                a.cmp_byte_r13(-16, 2); // Null
                a.jcc(0x85, pcs[*target as usize]);
                a.bind(nullish);
            }
            Op::InlineGuard(_, target) => {
                let miss = pcs[*target as usize];
                if let Some(guard) = chunk.site(pc).guard.filter(|_| layout.valid) {
                    // The weak pin prevents identity reuse. Value stores the RcBox base,
                    // while the bytecode target uses Rc::as_ptr (the data pointer).
                    let off = -(i32::from(guard.argc) + 1) * 16;
                    a.cmp_byte_r13(off, 8);
                    a.jcc(0x85, miss);
                    a.bytes(&[0x48, 0xb8]);
                    a.bytes(
                        &(guard.expected.wrapping_sub(layout.gc_data_off) as u64).to_le_bytes(),
                    );
                    a.cmp_qword_r13_rax(off + 8);
                    a.jcc(0x85, miss);
                    if guard.check_this {
                        a.cmp_byte_r13(off - 16, 8);
                        a.jcc(0x85, miss);
                    }
                    if guard.env != 0 {
                        a.bytes(&[0x48, 0xb8]);
                        a.bytes(&(guard.env as u64).to_le_bytes());
                        a.bytes(&[0x49, 0x39, 0x84, 0x24]);
                        a.bytes(
                            &(std::mem::offset_of!(super::JitCtx, env_raw) as i32).to_le_bytes(),
                        );
                        a.jcc(0x85, miss);
                    }
                    if rc_ok {
                        ssa::inline(&mut a, chunk, &pcs, pc, guard.argc, rc_strong, layout);
                    }
                } else {
                    // Fresh closures require the full environment and frame checks.
                    a.call_helper_ptr(H_INLINE_CLOSURE, pc as u32);
                    a.bytes(&[0x48, 0x85, 0xc0]);
                    a.jcc(0x84, miss);
                }
            }
            Op::Return => {
                // Each activation starts with ret=Undefined. Move the result
                // directly into the frame and exclude it from stack cleanup.
                let off = std::mem::offset_of!(super::JitCtx, ret) as i32;
                a.add_sp(-16);
                // The caller moves ret as a single 16-byte Value. Use a
                // matching full-width store so that load can forward.
                a.bytes(&[0xf3, 0x41, 0x0f, 0x6f, 0x45, 0]); // movdqu xmm0,[r13]
                a.bytes(&[0xf3, 0x41, 0x0f, 0x7f, 0x84, 0x24]);
                a.bytes(&off.to_le_bytes());
                a.jmp(ret_ok);
            }
            Op::ReturnUndef => a.jmp(ret_ok),
            Op::PushHandler(target) => {
                a.call_helper_ptr(H_PUSH_HANDLER, *target);
                a.bytes(&[0x49, 0x89, 0xc5]);
            }
            Op::PopHandler => {
                a.call_helper_ptr(H_POP_HANDLER, 0);
                a.bytes(&[0x49, 0x89, 0xc5]);
            }
            Op::Throw => {
                a.helper_spflag(H_EXEC, pc as u32, unwind);
                a.jmp(unwind);
            }
            Op::Call(argc, _) | Op::CallWithThis(argc, _) => {
                let cache = chunk.site(pc).cache;
                // Dynamic inline frames use the checked helper. The call IC
                // reserves the upper half of the pc for the matched way.
                if !layout.valid
                    || pc > u16::MAX as usize
                    || cache == 0
                    || i32::try_from(layout.gc_data_off).is_err()
                {
                    a.helper_spflag(H_CALL, pc as u32, unwind);
                    continue;
                }
                let method = matches!(op, Op::CallWithThis(..));
                let shape = CallShape {
                    argc: *argc,
                    method,
                    discard: method
                        && matches!(argc, 1 | 2)
                        && matches!(ops.get(pc + 1), Some(Op::Pop)),
                };
                let frame = chunk.site(pc).caller_frame;
                if frame == 0 {
                    a.bytes(&[0x31, 0xd2]); // xor edx,edx
                } else {
                    a.bytes(&[0x48, 0xba]); // movabs rdx,frame
                    a.bytes(&(frame as u64).to_le_bytes());
                }
                if let Some(target) = call_sites::target(prop_probes, shape) {
                    call_sites::call(&mut a, target, cache, pc, unwind);
                    continue;
                }
                let stub = *calls.entry(shape).or_insert_with(|| a.label());
                a.bytes(&[0x49, 0xb8]); // r8=first way, pinned by the owning Chunk
                a.bytes(&(cache as u64).to_le_bytes());
                a.bytes(&[0x41, 0xba]); // r10d=pc
                a.bytes(&(pc as u32).to_le_bytes());
                a.bytes(&[0xe8]);
                a.rel32(stub);
                a.jcc(0x82, unwind);
            }
            // H_NEW packs the argument count into the upper 16 bits. Larger
            // instruction indices use H_EXEC below, which reads both operands
            // from the opcode at the full-width index.
            Op::New(argc, _) if pc <= u16::MAX as usize => {
                a.helper_spflag(H_NEW, pc as u32 | ((*argc as u32) << 16), unwind);
            }
            Op::GetElem | Op::GetElemLocal(_) | Op::GetMethodElem => {
                let method = matches!(op, Op::GetMethodElem);
                let slow = a.label();
                let done = a.label();
                let slot = if let Op::GetElemLocal(slot) = op {
                    Some(*slot)
                } else {
                    None
                };
                if let Some(s) = slot {
                    let generic = a.label();
                    if emit_elem_local_number(&mut a, layout, s, generic) {
                        a.jmp(done);
                    }
                    a.bind(generic);
                }
                if prop_probe_offsets(layout).is_some() {
                    let stub = *element_stub.get_or_insert_with(|| a.label());
                    elements::read(
                        &mut a,
                        stub,
                        slot,
                        elements::Key::Stack { method },
                        rc_strong,
                        slow,
                        done,
                    );
                }
                a.bind(slow);
                let helper = if method { H_EXEC } else { super::H_GET_ELEM };
                if !method && ilayout.valid && i32::try_from(ilayout.latin1_units).is_ok() {
                    let stub = *string_element_stub.get_or_insert_with(|| a.label());
                    let miss = a.label();
                    elements::read_string(&mut a, stub, slot, miss, done);
                    a.bind(miss);
                }
                a.helper_spflag(helper, pc as u32, unwind);
                a.bind(done);
            }
            Op::SetElem | Op::SetElemDrop | Op::SetElemLocal(_) | Op::SetElemLocalDrop(_) => {
                let slow = a.label();
                let done = a.label();
                let keep = matches!(op, Op::SetElem | Op::SetElemLocal(_));
                let slot = match op {
                    Op::SetElemLocal(s) | Op::SetElemLocalDrop(s) => Some(*s),
                    _ => None,
                };
                // Only the non-plain edge can be a typed array. A dense
                // miss (e.g. array growth) should not probe a view cache.
                let nonplain = a.label();
                if let Some(slot) = slot {
                    if emit_set_elem_local_number(&mut a, layout, slot, keep, nonplain, slow) {
                        a.jmp(done);
                    } else {
                        a.jmp(slow);
                    }
                }
                a.bind(nonplain);
                if rc_ok {
                    let (stack, local, _, _) = *typed_store_stub
                        .get_or_insert_with(|| (a.label(), a.label(), a.label(), a.label()));
                    let stub = if slot.is_some() { local } else { stack };
                    typed::element_store(&mut a, stub, slot.is_some(), keep, rc_strong, slow);
                    a.jmp(done);
                }
                a.bind(slow);
                a.helper_spflag(super::H_SET_ELEM, pc as u32, unwind);
                a.bind(done);
            }
            Op::GetPropThis(..) | Op::GetPropLocal(..) | Op::GetMethod(..) => {
                let site = chunk.site(pc);
                let recv = match op {
                    Op::GetPropLocal(slot, ..) => PropRecv::Slot(*slot),
                    Op::GetPropThis(..) => PropRecv::This,
                    _ => PropRecv::StackMethod {
                        string_proto: (ilayout.valid && site.string)
                            .then(|| i32::try_from(ilayout.string_proto).ok())
                            .flatten(),
                        array: site.array,
                    },
                };
                let slow = a.label();
                let done = a.label();
                if site.length && layout.valid {
                    fast_paths::array_length(&mut a, layout, Some(recv), done);
                    fast_paths::string_length(&mut a, Some(recv), done);
                }
                // A site can become polymorphic after compilation. Consult its
                // live ways on a snapshot miss before falling back to Rust.
                if site.preferred.is_some() || site.own_pair.is_some() {
                    let retry = a.label();
                    // Snapshot probes only accept ordinary objects. Route
                    // primitive methods through the live prototype probe.
                    let snapshot_recv = match recv {
                        PropRecv::StackMethod { .. } => PropRecv::StackMethod {
                            string_proto: None,
                            array: false,
                        },
                        _ => recv,
                    };
                    if emit_site_word(&mut a, layout, site, Some(snapshot_recv), retry) {
                        let numeric = !matches!(op, Op::GetMethod(..))
                            && field_math::emit(
                                &mut a,
                                chunk,
                                layout,
                                &pcs,
                                pc,
                                prop_probes.map(|p| p[5]),
                                retry,
                            );
                        if !numeric
                            && !elements::borrowed(
                                &mut a,
                                chunk,
                                layout,
                                &pcs,
                                pc,
                                &mut element_stub,
                                retry,
                            )
                            && !predicates::consume_field(&mut a, chunk, layout, &pcs, pc, retry)
                        {
                            if matches!(op, Op::GetMethod(..)) {
                                // Callable values are objects. A non-object
                                // still needs normal argument evaluation.
                                predicates::unpack_object(&mut a, retry);
                                a.bytes(&[0x4c, 0x89, 0xd2, 0xb8, 8, 0, 0, 0]);
                                a.inc_strong_rdx(rc_strong);
                                a.store_pair_r13(0);
                                a.add_sp(16);
                            } else {
                                let stub = *decode_stub.get_or_insert_with(|| a.label());
                                a.bytes(&[0xe8]);
                                a.rel32(stub);
                            }
                        }
                        retries.push((retry, site.cache, recv, slow, done));
                        cold.push((slow, done, H_GET_PROP, pc as u32));
                        a.bind(done);
                        continue;
                    }
                }
                if emit_live_prop_value(&mut a, prop_probes, site.cache, recv, slow) {
                    cold.push((slow, done, H_GET_PROP, pc as u32));
                } else {
                    a.bind(slow);
                    a.helper_spflag(H_GET_PROP, pc as u32, unwind);
                }
                a.bind(done);
            }
            Op::GetProp(..) => {
                let slow = a.label();
                let done = a.label();
                if let Some(probes) = prop_probes {
                    if chunk.site(pc).length {
                        fast_paths::array_length(&mut a, layout, None, done);
                        fast_paths::string_length(&mut a, None, done);
                    }
                    a.cmp_byte_r13(-16, 8);
                    a.jcc(0x85, slow);
                    a.bytes(&[0x4d, 0x8b, 0x55, 0xf8]); // r10 = receiver
                    a.bytes(&[0x49, 0x83, 0xba]);
                    a.bytes(&rc_strong.to_le_bytes());
                    a.bytes(&[1]);
                    a.jcc(0x86, slow); // final drop needs Rust
                                       // The integer-only probe can replace the receiver in place.
                    a.bytes(&[0x66, 0x49, 0x0f, 0x6e, 0xc2]); // xmm0 = r10
                    a.add_sp(-16);
                    a.bytes(&[0x49, 0xb8]);
                    a.bytes(&(chunk.site(pc).cache as u64).to_le_bytes());
                    a.bytes(&[0x48, 0xb8]);
                    a.bytes(&(probes[0] as u64).to_le_bytes());
                    a.bytes(&[0xff, 0xd0, 0x85, 0xc0]);
                    let miss = a.label();
                    a.jcc(0x84, miss);
                    a.bytes(&[0x66, 0x49, 0x0f, 0x7e, 0xc2, 0x49, 0xff, 0x8a]);
                    a.bytes(&rc_strong.to_le_bytes());
                    a.jmp(done);
                    a.bind(miss);
                    a.add_sp(16);
                }
                a.bind(slow);
                a.helper_spflag(H_GET_PROP, pc as u32, unwind);
                a.bind(done);
            }
            Op::SetPropThisDrop(..)
            | Op::SetPropLocalDrop(..)
            | Op::SetPropDrop(..)
            | Op::SetProp(..)
            | Op::AppendProp(..) => {
                let keep = matches!(op, Op::SetProp(..));
                let recv = match op {
                    Op::SetPropLocalDrop(slot, ..) => PropRecv::Slot(*slot),
                    Op::SetPropDrop(..) | Op::SetProp(..) => PropRecv::StackStore,
                    Op::AppendProp(..) => PropRecv::StackAppend,
                    _ => PropRecv::This,
                };
                let slow = a.label();
                let done = a.label();
                let helper = if matches!(op, Op::AppendProp(..)) {
                    H_EXEC
                } else {
                    H_SET_PROP
                };
                if keep {
                    // Only copy owner-free scalars after the shared stub
                    // consumes the receiver and moves the RHS into the heap.
                    a.cmp_byte_r13(-16, 4);
                    a.jcc(0x87, slow);
                }
                if fast_paths::store(
                    &mut a,
                    layout,
                    recv,
                    chunk.site(pc).cache,
                    prop_probes,
                    slow,
                ) {
                    if keep {
                        // The successful store left the input bytes intact.
                        a.load_pair_r13(16);
                        a.store_pair_r13(0);
                        a.add_sp(16);
                    }
                    cold.push((slow, done, helper, pc as u32));
                } else {
                    a.bind(slow);
                    a.helper_spflag(helper, pc as u32, unwind);
                }
                a.bind(done);
            }
            Op::IterStepL(..) => a.helper_spflag(super::H_ITER_STEP, pc as u32, unwind),
            _ => a.helper_spflag(H_EXEC, pc as u32, unwind),
        }
    }
    a.call_helper_ptr(H_RETURN, 0);
    a.bytes(&[0x49, 0x89, 0xc5]);
    a.jmp(ret_ok);

    a.bind(interrupt);
    a.call_helper_ptr(H_TERMINATE, 0);
    a.jmp(ret_throw);

    a.bind(unwind);
    a.call_helper_pair(H_UNWIND, 0);
    a.bytes(&[0x48, 0x85, 0xc0]); // test returned catch address
    a.jcc(0x84, ret_throw);
    a.bytes(&[0x49, 0x89, 0xd5, 0xff, 0xe0]); // r13=rdx; jmp rax

    let epilogue = |a: &mut Asm, ok: bool| {
        a.bytes(&[0x4d, 0x89, 0x6c, 0x24, 0x10]); // ctx.final_sp = r13
        if ok {
            a.bytes(&[0xb8, 1, 0, 0, 0]);
        } else {
            a.bytes(&[0x31, 0xc0]);
        }
        a.bytes(&[0x41, 0x5f, 0x41, 0x5e, 0x41, 0x5d, 0x41, 0x5c, 0x5d, 0xc3]);
    };
    a.bind(ret_ok);
    epilogue(&mut a, true);
    a.bind(ret_throw);
    epilogue(&mut a, false);

    for (retry, cache, recv, slow, done) in retries {
        a.bind(retry);
        if emit_live_prop_value(&mut a, prop_probes, cache, recv, slow) {
            a.jmp(done);
        } else {
            a.jmp(slow);
        }
    }
    for (slow, resume, helper, pc) in cold {
        a.bind(slow);
        if helper == H_ADD_STRINGS {
            let width = match &ops[pc as usize + 1..] {
                [Op::Add, Op::StoreNameCached(..), _, ..] => 3,
                [Op::StoreNameCached(..), _, ..] => 2,
                _ => 0,
            };
            if width != 0 {
                let miss = a.label();
                a.bytes(&[0x4c, 0x89, 0xe7, 0xbe]);
                a.bytes(&pc.to_le_bytes());
                a.bytes(&[0x4c, 0x89, 0xea, 0x48, 0xb8]);
                a.bytes(&(crate::bytecode::jit_append_global as *const () as usize).to_le_bytes());
                a.bytes(&[0xff, 0xd0, 0x84, 0xc0]);
                a.jcc(0x84, miss);
                a.add_sp(-16 * width);
                a.jmp(pcs[pc as usize + width as usize]);
                a.bind(miss);
            }
        }
        if helper == H_ADD_STRINGS && matches!(ops.get(pc as usize + 1), Some(Op::StoreLocal(_))) {
            fast_paths::append_byte(&mut a, resume);
        }
        // Keep character comparisons off the hot numeric path.
        if helper == H_EXEC {
            let condition = match ops[pc as usize] {
                Op::Lt => Some(0x92),
                Op::Gt => Some(0x97),
                Op::Le => Some(0x96),
                Op::Ge => Some(0x93),
                _ => None,
            };
            if let Some(setcc) = condition {
                fast_paths::compare_bytes(&mut a, setcc, resume);
            }
        }
        a.helper_spflag(helper, pc, unwind);
        a.jmp(resume);
    }
    predicates.emit(&mut a, layout, ilayout);
    // Share the packed-value decoder across ordinary field reads in this
    // chunk. All guards ran before calling this leaf.
    if let Some(stub) = decode_stub {
        a.bind(stub);
        clone_packed(&mut a, rc_strong);
        a.bytes(&[0xc3]); // ret
    }
    if !primitive_edges.is_empty() {
        let pair = a.label();
        a.bind(pair);
        a.primitive_pair();
        for (convert, apply, slow) in primitive_edges {
            a.bind(convert);
            a.bytes(&[0xe8]);
            a.rel32(pair);
            a.jcc(0x82, slow);
            a.jmp(apply);
        }
    }
    if let Some(stub) = scalar_read_stub {
        typed::scalar_read(&mut a, stub, layout);
    }
    if let Some(stub) = typed_store_stub {
        typed::store(&mut a, stub, layout, rc_strong);
    }
    if let Some(stub) = element_stub {
        elements::emit(&mut a, stub, layout, Some(integer_entry.unwrap().0));
    }
    if let Some(stub) = string_element_stub {
        elements::string_stub(&mut a, stub, ilayout.latin1_units as i32);
    }
    if let Some(stub) = borrowed_element_stub {
        elements::emit(&mut a, stub, layout, None);
    }
    call_sites::emit(&mut a, layout, ilayout, calls, &mut code_unit_stub);
    if let Some(stub) = code_unit_stub {
        fast_paths::code_unit_stub(&mut a, stub, rc_strong, ilayout);
    }
    let mut numeric_offset = numeric_call::emit(&mut a, chunk, layout, ilayout);
    let code = if let Some(array_loop::Guards::Nested(plan)) = array_guards
        .first_mut()
        .map(Box::as_mut)
        .filter(|g| matches!(g,array_loop::Guards::Nested(p) if p.entry.is_some()))
    {
        let mut offsets = [numeric_offset.unwrap_or_default(), plan.entry.unwrap()];
        let code = a.finish(&mut pc_offsets, &mut offsets);
        numeric_offset = numeric_offset.map(|_| offsets[0]);
        plan.entry = Some(offsets[1]);
        code
    } else {
        a.finish(&mut pc_offsets, numeric_offset.as_mut_slice())
    };
    Image {
        numeric_offset,
        array_guards,
        code,
        pc_offsets,
        needs_global: ops.iter().any(|o| {
            matches!(
                o,
                Op::LoadName(..)
                    | Op::LoadNameForCall(..)
                    | Op::StoreNameCached(..)
                    | Op::UpdateNameCached(..)
            )
        }),
    }
}

fn install(image: Image, max_stack: usize, prop_probes: Option<Rc<PropProbes>>) -> Option<JitCode> {
    let Image {
        numeric_offset,
        array_guards,
        code,
        pc_offsets,
        needs_global,
    } = image;
    let len = code.len();
    let mem = unsafe { sys::alloc_exec(code.as_ptr(), len) };
    if mem.is_null() {
        return None;
    }
    Some(JitCode {
        numeric_entry: numeric_offset.map_or(0, |offset| mem as usize + offset),
        _prop_probes: prop_probes,
        _array_guards: array_guards,
        scalar_shape: std::sync::atomic::AtomicU32::new(0),
        mem,
        len,
        pc_offsets,
        max_stack,
        needs_global,
    })
}

extern "sysv64" fn next_random() -> f64 {
    crate::builtins::next_random()
}

unsafe extern "sysv64" fn enter_fields(ctx: *mut crate::jit::JitCtx, pc: u32, count: u32) -> u32 {
    unsafe { crate::bytecode::field_run::enter(ctx, pc, count) }
}

#[cfg(test)]
mod branch_tests {
    use super::Asm;

    #[test]
    fn wide_branches_keep_entries_and_target_both_directions() {
        let mut a = Asm::new();
        let head = a.label();
        let tail = a.label();
        a.bind(head);
        for _ in 0..64 {
            a.jcc(0x85, tail);
            a.jmp(head);
        }
        a.bind(tail);
        let mut pcs = [0, 6, 11, 704];
        let mut entries = [11, 704];
        let code = a.finish(&mut pcs, &mut entries);
        assert_eq!(pcs, [0, 6, 11, 704]);
        assert_eq!(entries, [11, 704]);
        assert_eq!(code.len(), 704);
        for (i, pair) in code.as_chunks::<11>().0.iter().enumerate() {
            let start = i as i32 * 11;
            let forward = i32::from_le_bytes(pair[2..6].try_into().unwrap());
            let back = i32::from_le_bytes(pair[7..11].try_into().unwrap());
            assert_eq!(start + 6 + forward, 704);
            assert_eq!(start + 11 + back, 0);
        }
    }
}
