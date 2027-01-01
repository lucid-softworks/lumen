//! Backward local liveness over the shared CFG. A dead local load can transfer ownership
//! to the operand stack; no runtime type feedback or speculative representation is needed.
use super::Cfg;
use crate::bytecode::{Chunk, Op};

#[derive(Default)]
pub(crate) struct LastUses {
    last: Vec<bool>,
    #[cfg(target_arch = "x86_64")]
    initial: Vec<bool>,
}

impl LastUses {
    pub(crate) fn build(chunk: &Chunk, cfg: &Cfg) -> Self {
        let (_, slots) = chunk.jit_frame();
        // Captured/aliased frames and exception edges need a separate escape/handler model.
        // Bound compile-time memory and fixed-point work for large generated functions.
        if !chunk.jit_no_activation()
            || slots > 128
            || chunk.jit_ops().len() > 4096
            || !cfg.handler_roots().is_empty()
            || std::env::var_os("LUMEN_JIT_NO_LAST_USES").is_some()
        {
            return Self::default();
        }
        let pinned = chunk.sloppy_arg_slots_mask();
        let facts = Self::analyze(chunk.jit_ops(), cfg, pinned);
        #[cfg(target_arch = "x86_64")]
        let facts = Self {
            initial: first_stores(chunk.jit_ops(), cfg, chunk.jit_frame().0),
            ..facts
        };
        facts
    }

    #[cfg(target_arch = "x86_64")]
    pub(crate) fn initial_store(&self, pc: usize) -> bool {
        self.initial.get(pc).copied().unwrap_or(false)
    }

    pub(crate) fn contains(&self, pc: usize) -> bool {
        self.last.get(pc).copied().unwrap_or(false)
    }

    fn analyze(ops: &[Op], cfg: &Cfg, pinned: u128) -> Self {
        let blocks = cfg.blocks();
        let mut inputs = vec![0u128; blocks.len()];
        let mut outputs = inputs.clone();
        let effects: Vec<_> = ops.iter().map(effect).collect();
        let summaries: Vec<_> = blocks
            .iter()
            .map(|block| {
                let (mut reads, mut writes) = (0, 0);
                for &(uses, defs) in &effects[block.start..block.end] {
                    reads |= uses & !writes;
                    writes |= defs;
                }
                (reads, writes)
            })
            .collect();
        // Monotone union reaches a fixed point, including loop-carried uses and diamonds.
        // A budget exhaustion safely declines the optimization instead of using partial facts.
        for _ in 0..256 {
            let mut changed = false;
            for id in cfg.rpo().iter().rev() {
                let k = id.0 as usize;
                let out = blocks[k]
                    .successors
                    .iter()
                    .fold(0, |bits, next| bits | inputs[next.0 as usize]);
                let (reads, writes) = summaries[k];
                let input = reads | (out & !writes);
                changed |= inputs[k] != input;
                inputs[k] = input;
                outputs[k] = out;
            }
            if !changed {
                let mut last = vec![false; ops.len()];
                for (k, block) in blocks.iter().enumerate() {
                    let mut live = outputs[k];
                    for pc in (block.start..block.end).rev() {
                        if let Op::LoadLocal(slot) = ops[pc] {
                            last[pc] = (live | pinned) & bit(slot) == 0;
                        }
                        let (reads, writes) = effects[pc];
                        live = reads | (live & !writes);
                    }
                }
                return Self {
                    last,
                    ..Self::default()
                };
            }
        }
        Self::default()
    }
}

// Non-parameter locals start as Undefined in unaliased frames. Before
// the first backward target every path advances in bytecode order. The
// union of all earlier accesses therefore overestimates every incoming
// path, including skipped branches. Unknown operations touch all slots.
#[cfg(target_arch = "x86_64")]
fn first_stores(ops: &[Op], cfg: &Cfg, params: usize) -> Vec<bool> {
    let mut untouched = u128::MAX.checked_shl(params as u32).unwrap_or(0);
    let mut stores = Vec::new();
    for (k, block) in cfg.blocks().iter().enumerate() {
        if block.predecessors.iter().any(|pred| pred.0 as usize >= k) {
            break;
        }
        for pc in block.start..block.end {
            if let Op::StoreLocal(slot) = ops[pc] {
                if untouched & bit(slot) != 0 {
                    stores.resize(pc + 1, false);
                    stores[pc] = true;
                }
            }
            let (uses, defs) = effect(&ops[pc]);
            untouched &= !(uses | defs);
            if untouched == 0 {
                return stores;
            }
        }
    }
    stores
}

fn bit(slot: u16) -> u128 {
    1u128.checked_shl(slot as u32).unwrap_or(u128::MAX)
}

/// Read/write sets concern frame slots, not heap effects. Calls may mutate objects but cannot
/// inspect uncaptured slots. Unknown opcodes conservatively keep every slot live.
fn effect(op: &Op) -> (u128, u128) {
    use Op::*;
    match *op {
        LoadLocal(s)
        | GetPropLocal(s, ..)
        | SetPropLocalDrop(s, ..)
        | GetElemLocal(s)
        | SetElemLocal(s)
        | SetElemLocalDrop(s)
        | ToPropKeyLocal(s) => (bit(s), 0),
        // Closing a deferred array iterator needs the adjacent array slot.
        IterCloseL(s) | IterAbortL(s) => (bit(s) | bit(s.saturating_add(1)), 0),
        AssignPair(a, b) => (bit(a) | bit(b), bit(a) | bit(b)),
        IterStepL(a, b) => (bit(a) | bit(b), 0),
        UpdateLocal(s, _) => (bit(s), bit(s)),
        StoreLocal(s) | Tdz(s) => (0, bit(s)),
        ResetSlots(start, count) => (
            0,
            (start..start.saturating_add(count)).fold(0, |v, s| v | bit(s)),
        ),
        Const(_)
        | Undef
        | Dup
        | Dup2
        | Pop
        | LoadThis
        | LoadName(..)
        | LoadNameForCall(..)
        | StoreName(_)
        | StoreNameCached(..)
        | UpdateName(..)
        | UpdateNameCached(..)
        | GetProp(..)
        | GetPropThis(..)
        | SetProp(..)
        | SetPropDrop(..)
        | SetPropThisDrop(..)
        | ToStr
        | GetIter
        | DestructureGuard
        | ObjectRest(_)
        | DestructureArr(_)
        | DeleteProp(..)
        | GetPrivate(_)
        | GetPrivateMethod(_)
        | SetPrivate(_)
        | UpdatePrivate(..)
        | DeleteElem(_)
        | CallSpread(_)
        | CallSpreadThis(_)
        | AppendProp(..)
        | GetElem
        | SetElem
        | SetElemDrop
        | UpdateProp(..)
        | UpdateElem(_)
        | ToPropKey
        | GetMethod(..)
        | GetMethodElem
        | Jump(_)
        | JumpIfFalse(_)
        | JumpIfFalsePeek(_)
        | JumpIfTruePeek(_)
        | JumpIfNotNullishPeek(_)
        | Call(..)
        | CallWithThis(..)
        | InlineGuard(..)
        | New(..)
        | MakeRegExp(..)
        | MakeArray(_)
        | MakeObject(..)
        | DefineLiteralData(_)
        | DefineLiteralMethod(..)
        | SpreadLiteral
        | Throw
        | Return
        | ReturnUndef => (0, 0),
        _ if stack_operator(op) => (0, 0),
        _ => (u128::MAX, 0),
    }
}

// Operators consume operands, even when coercion re-enters JavaScript; escaped bindings
// are excluded by the frame gate above.
fn stack_operator(op: &Op) -> bool {
    use Op::*;
    matches!(
        *op,
        Add | Sub
            | Mul
            | Div
            | Mod
            | BitAnd
            | BitOr
            | BitXor
            | Shl
            | Shr
            | UShr
            | Lt
            | Gt
            | Le
            | Ge
            | EqEq
            | NotEq
            | StrictEq
            | StrictNotEq
            | InstanceOf(_)
            | GenBin(_)
            | Neg
            | Plus
            | Not
            | BitNot
            | Typeof
            | TypeofName(_)
            | Void
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn graph(ops: &[Op]) -> Cfg {
        // These fixtures only need exact depths for loads, stores, branches and returns.
        Cfg::build_with(ops, |pc| {
            Some(match ops[pc] {
                Op::LoadLocal(_) | Op::Undef => (0, 1),
                Op::StoreLocal(_) | Op::Pop | Op::JumpIfFalse(_) | Op::Return => (1, 0),
                _ => (0, 0),
            })
        })
        .unwrap()
    }

    fn last(ops: &[Op]) -> LastUses {
        LastUses::analyze(ops, &graph(ops), 0)
    }

    #[cfg(target_arch = "x86_64")]
    #[test]
    fn initial_stores_exclude_parameters_joins_and_backward_targets() {
        use Op::*;
        let ops = [
            Undef,
            StoreLocal(0),
            Undef,
            JumpIfFalse(6),
            Undef,
            StoreLocal(1),
            Undef,
            StoreLocal(1),
            Undef,
            StoreLocal(2),
            Undef,
            StoreLocal(3),
            LoadLocal(0),
            JumpIfFalse(15),
            Jump(10),
            ReturnUndef,
        ];
        let stores = first_stores(&ops, &graph(&ops), 1);
        let marked: Vec<_> = (0..stores.len()).filter(|&pc| stores[pc]).collect();
        assert_eq!(marked, [5, 9]);
    }

    #[test]
    fn only_final_read_moves() {
        let uses = last(&[Op::LoadLocal(0), Op::Pop, Op::LoadLocal(0), Op::Return]);
        assert!(!uses.contains(0));
        assert!(uses.contains(2));
    }

    #[test]
    fn overwrite_ends_previous_value_lifetime() {
        let uses = last(&[
            Op::LoadLocal(0),
            Op::Pop,
            Op::Undef,
            Op::StoreLocal(0),
            Op::LoadLocal(0),
            Op::Return,
        ]);
        assert!(uses.contains(0));
        assert!(uses.contains(4));
    }

    #[test]
    fn successor_use_keeps_value_alive_on_both_paths() {
        let uses = last(&[
            Op::LoadLocal(0),
            Op::JumpIfFalse(4),
            Op::LoadLocal(0),
            Op::Return,
            Op::Undef,
            Op::Return,
        ]);
        assert!(!uses.contains(0));
        assert!(uses.contains(2));
    }

    #[test]
    fn backedge_keeps_loop_carried_value_alive() {
        let uses = last(&[
            Op::LoadLocal(0),
            Op::Pop,
            Op::LoadLocal(1),
            Op::JumpIfFalse(5),
            Op::Jump(0),
            Op::LoadLocal(0),
            Op::Return,
        ]);
        assert!(!uses.contains(0));
        assert!(!uses.contains(2));
        assert!(uses.contains(5));
    }

    #[test]
    fn implicit_slot_reads_and_unknown_ops_are_barriers() {
        assert_eq!(effect(&Op::GetPropLocal(3, 0, 0)), (8, 0));
        assert_eq!(effect(&Op::IterStepL(2, 4)), (20, 0));
        assert_eq!(effect(&Op::MakeClosure(0, 0)), (u128::MAX, 0));
        assert_eq!(effect(&Op::ResetSlots(2, 3)), (0, 28));
    }
}
