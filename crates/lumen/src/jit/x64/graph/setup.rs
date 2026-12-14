//! Reuse the private heap built by a completed allocation loop. No host
//! pointers or JS objects are stored here. A hit copies the template into
//! the ordinary working arena and executes the rest of the function.
//! All entry guards, side exits and publication still use the normal path.
use super::*;
use crate::jit_ir::Cfg;

// Two control words after the frame and traversal scratch space. The
// first is zero for normal execution, one to suspend, or the allocation
// cursor when resuming. The second preserves the remaining loop budget.
pub(super) const CONTROL: i32 = END + FRAME as i32;
const MODE: usize = ((CONTROL - REF) / 4) as usize;
const HEAP: usize = ((FRESH - REF) / 4) as usize;
const ROOT: usize = ((END - REF) / 4) as usize;
const MAX_WORDS: usize = 64 * 1024;

pub(super) fn boundary(c: &Chunk) -> Option<usize> {
    use Op::*;
    let ops = c.jit_ops();
    let loops: Vec<_> = ops
        .iter()
        .enumerate()
        .filter_map(|(pc, op)| match *op {
            Jump(t) if t as usize <= pc => Some((t as usize, pc + 1)),
            _ => None,
        })
        .collect();
    // Require a distinct following loop. Never suspend in a nested
    // loop, at a merge with live operands or across an induction edge.
    let &(start, end) = loops.iter().find(|&&(start, end)| {
        ops[start..end].iter().any(|op| matches!(op, New(..)))
            && loops.iter().any(|&(head, _)| head >= end)
            && ops.iter().enumerate().all(|(pc, op)| match *op {
                Jump(t) | JumpIfFalse(t) | JumpIfTruePeek(t) | JumpIfFalsePeek(t) => {
                    if pc < end {
                        t as usize <= end
                    } else {
                        t as usize >= end
                    }
                }
                _ => true,
            })
    })?;
    if !ops[start..end]
        .iter()
        .any(|op| matches!(*op, JumpIfFalse(t) if t as usize==end))
    {
        return None;
    }
    (Cfg::build(c).ok()?.stack_depth_at(end) == Some(0)).then_some(end)
}

struct Image {
    heap: Vec<i32>,
    locals: Vec<i32>,
    output: i32,
    budget: i32,
}
pub(super) struct Setup {
    inputs: Vec<usize>,
    previous: Option<Vec<i32>>,
    oversized: bool,
    live: Vec<usize>,
    slots: usize,
    image: Option<Image>,
}

impl Setup {
    pub(super) fn new(m: &mut link::Model, c: &Chunk, end: usize) -> Self {
        use Op::*;
        m.arena.resize(MODE + 2, 0);
        // Identity inputs are already guarded. Compare all remaining
        // scalar dependencies, including inherited properties, after
        // run_call has refreshed them. One offset per source suffices.
        let mut inputs = Vec::new();
        for guard in &m.guards {
            for (_, input) in &guard.reads {
                if let Input::Number(offsets) = input {
                    inputs.push(offsets[0]);
                }
            }
        }
        let (params, slots) = c.jit_frame();
        let mut live = vec![];
        for arg in 0..params {
            let used = c.jit_ops()[..end].iter().any(|op| match *op {
                LoadLocal(s)
                | StoreLocal(s)
                | GetPropLocal(s, ..)
                | SetPropLocalDrop(s, ..)
                | GetElemLocal(s)
                | SetElemLocalDrop(s)
                | UpdateLocal(s, _) => s as usize == arg,
                _ => false,
            });
            if used {
                inputs.push(ROOT + 1 + arg)
            } else {
                live.push(1 + arg)
            }
        }
        Self {
            inputs,
            previous: None,
            oversized: false,
            live,
            slots: slots + 1,
            image: None,
        }
    }

    pub(super) fn run(
        &mut self,
        a: &mut [i32],
        entry: unsafe extern "C" fn(*mut i32) -> i32,
    ) -> i32 {
        // Capture only after seeing the same inputs twice. A changing
        // workload pays no heap copy or extra native entry on a miss.
        let same = self
            .previous
            .as_ref()
            .is_some_and(|key| self.inputs.iter().zip(key).all(|(&i, &v)| a[i] == v));
        if !same {
            self.image = None;
            self.oversized = false;
            let key = self.previous.get_or_insert_with(Vec::new);
            key.clear();
            key.extend(self.inputs.iter().map(|&i| a[i]));
            a[MODE] = 0;
        } else if self.oversized {
            a[MODE] = 0;
        } else if let Some(image) = &self.image {
            a[HEAP..HEAP + image.heap.len()].copy_from_slice(&image.heap);
            for (k, &v) in image.locals.iter().enumerate() {
                if !self.live.contains(&k) {
                    a[ROOT + k] = v
                }
            }
            a[OUT] = image.output;
            a[MODE] = FRESH + 4 * image.heap.len() as i32;
            a[MODE + 1] = image.budget;
        } else {
            a[MODE] = 1;
        }
        let capturing = a[MODE] == 1;
        // SAFETY: same guarded arena and live allocation as Code::run_call.
        let result = unsafe { entry(a.as_mut_ptr()) };
        if !capturing || !(FRESH..=END).contains(&a[MODE]) {
            return result;
        }
        let len = ((a[MODE] - FRESH) / 4) as usize;
        if len > 0 && len <= MAX_WORDS {
            self.image = Some(Image {
                heap: a[HEAP..HEAP + len].to_vec(),
                locals: a[ROOT..ROOT + self.slots].to_vec(),
                output: a[OUT],
                budget: a[MODE + 1],
            });
        }
        self.oversized = self.image.is_none();
        // Discard any derived address stream at the boundary.
        a[2] = 0;
        // SAFETY: the generated suspension saved a checked cursor and
        // budget at an empty-stack root block. Resume once in this arena.
        unsafe { entry(a.as_mut_ptr()) }
    }
}

#[cfg(test)]
impl Setup {
    pub(super) fn captured(&self) -> bool {
        self.image.is_some()
    }
}
