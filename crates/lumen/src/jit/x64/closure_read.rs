//! Free reads inside exact-identity closure inlines. The owner thread snapshots
//! opaque addresses. The compiler thread only emits guards against them.
use super::{Asm, Chunk, Op};
use crate::value::{Callable, JitLayout};
use std::rc::Rc;

#[derive(Clone, Copy)]
pub(super) struct Read {
    scopes: [(usize, u32); 3],
    binding: usize,
}

impl Read {
    pub(super) fn capture(chunk: &Chunk, pc: usize) -> Option<Self> {
        let Op::LoadClosureName(name, target, ..) = chunk.jit_ops()[pc] else {
            return None;
        };
        let callee = chunk.jit_inline_target(target).pin.upgrade()?;
        let borrowed = callee.try_borrow().ok()?;
        let Callable::User(user) = &borrowed.call else {
            return None;
        };
        let mut current = user.env.clone();
        let mut scopes = [(0, 0); 3];
        for guard in &mut scopes {
            let scope = current.try_borrow().ok()?;
            if scope.with_obj.is_some() {
                return None;
            }
            *guard = (Rc::as_ptr(&current) as usize, scope.vars.generation());
            if let Some(binding) = scope.vars.get(chunk.jit_name(name)) {
                return binding.import_ref.is_none().then_some(Self {
                    scopes,
                    binding: binding as *const _ as usize,
                });
            }
            let parent = scope.parent.clone()?;
            drop(scope);
            current = parent;
        }
        None
    }

    pub(super) fn emit(self, a: &mut Asm, layout: &JitLayout, call: bool, miss: usize) {
        // InlineGuard proved the exact closure identity (weak pin prevents ABA).
        // Its hidden local owns the unchanged scope chain until this body exits.
        // Validate every generation at the read, even after an intervening getter:
        // an insertion could shadow the binding or move its storage.
        for (scope, generation) in self.scopes {
            if scope == 0 {
                break;
            }
            a.bytes(&[0x48, 0xb9]);
            a.bytes(&scope.to_le_bytes());
            a.mem(&[0x81], 0xb9, layout.scope_gen as i32);
            a.bytes(&generation.to_le_bytes());
            a.jcc(0x85, miss);
        }
        a.bytes(&[0x48, 0xb9]);
        a.bytes(&self.binding.to_le_bytes());
        a.mem(&[0x80], 0xb9, layout.binding_init as i32);
        a.bytes(&[0]);
        a.jcc(0x84, miss);
        a.mem(&[0x48, 0x8b], 0x81, layout.binding_value as i32);
        a.mem(&[0x48, 0x8b], 0x91, layout.binding_value as i32 + 8);
        let copy = a.label();
        a.bytes(&[0x3c, 5]);
        a.jcc(0x84, miss); // BigInt clone
        a.jcc(0x82, copy);
        a.inc_strong_rdx(layout.rc_strong_off as i32);
        a.bind(copy);
        if call {
            // A lexical reference has no with-object receiver.
            a.bytes(&[0x41, 0xc6, 0x45, 0x00, 0]);
            a.add_sp(16);
        }
        a.store_pair_r13(0);
        a.add_sp(16);
    }
}
