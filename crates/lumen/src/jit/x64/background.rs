//! The worker only lowers owned bytecode and scalar metadata to bytes. Cache and
//! probe addresses are opaque immediates, never dereferenced off the JS thread.
//! The receiving Chunk owns the caches and pins the probes until installation.
//! Dropping a Chunk cancels publication, even if its job is already in flight.
use super::scalar::leaf::Leaf;
use super::{emit_code, install, Chunk, Image, JitCode, Op, PropProbes};
use crate::{bytecode::IcState, interpreter::InterpLayout, value::JitLayout};
use std::{
    rc::Rc,
    sync::{mpsc, OnceLock},
};

#[derive(Clone, Copy)]
pub(in crate::jit) struct Guard {
    pub frame_slots: (usize, usize),
    pub expected: usize,
    pub env: usize,
    pub argc: u16,
    pub check_this: bool,
}

#[derive(Clone, Copy, Default)]
pub(in crate::jit) struct Site {
    pub cache: usize,
    pub capture: Option<i32>,
    pub caller_frame: usize,
    pub own_pair: Option<[IcState; 2]>,
    pub preferred: Option<IcState>,
    pub guard: Option<Guard>,
    pub forward_args: bool,
    pub array: bool,
    pub string: bool,
    pub code_unit: bool,
    pub char_at: bool,
    pub math: Option<u8>,
    pub affine_loop: bool,
    pub length: bool,
    pub typeof_tag: Option<u8>,
    pub view: Option<crate::value::TaKind>,
    #[cfg(not(windows))]
    pub integer_ctor: Option<crate::value::TaKind>,
}

impl Site {
    // A consumer may reuse an earlier receiver proof only if every
    // accepted shape maps this key to the same own data slot.
    pub(super) fn common_slot(self) -> Option<([u32; 2], u32)> {
        if let Some(s) = self.preferred {
            return (s.depth == 0).then_some(([s.recv_shape; 2], s.slot));
        }
        let [a, b] = self.own_pair?;
        (a.slot == b.slot).then_some((
            [
                a.recv_shape.min(b.recv_shape),
                a.recv_shape.max(b.recv_shape),
            ],
            a.slot,
        ))
    }

    fn read(chunk: &Chunk, pc: usize) -> Self {
        let mut site = Self::default();
        match chunk.jit_ops()[pc] {
            Op::Jump(_) => site.affine_loop = chunk.has_affine_loop(pc),
            Op::LoadLocal(s) => site.forward_args = chunk.virtual_arguments() == Some(s),
            Op::LoadCap(n) | Op::StoreCap(n) | Op::StoreCapInit(n) => {
                let limit = i32::MAX as usize - std::mem::size_of::<crate::interpreter::Binding>();
                site.capture = chunk
                    .jit_capture_offset(n)
                    .filter(|&off| off <= limit)
                    .map(|off| off as i32);
            }
            Op::Typeof => {
                if let Some(Op::Const(k)) = chunk.jit_ops().get(pc + 1) {
                    site.typeof_tag = chunk.jit_typeof_tag(*k);
                }
            }
            Op::InstanceOf(c) => site.cache = chunk.jit_cache_ptr(c),
            Op::Const(k) if chunk.jit_const_is_str(k) => {
                site.cache = chunk.jit_const_ptr(k) as usize
            }
            Op::LoadName(_, c)
            | Op::LoadNameForCall(_, c)
            | Op::UpdateNameCached(_, c, _)
            | Op::StoreNameCached(_, c) => {
                site.cache = chunk.jit_name_cache_ptr(c);
                site.view = chunk.jit_name_view(c);
                #[cfg(not(windows))]
                if let Op::LoadName(n, _) = chunk.jit_ops()[pc] {
                    use crate::value::TaKind;
                    // A hint only. The generated entry checks the actual view.
                    site.integer_ctor = match chunk.jit_name(n) {
                        "Uint8Array" => Some(TaKind::U8),
                        "Uint16Array" => Some(TaKind::U16),
                        "Int32Array" => Some(TaKind::I32),
                        "Uint32Array" => Some(TaKind::U32),
                        _ => None,
                    };
                }
            }
            Op::GetProp(_, c)
            | Op::GetMethod(_, c)
            | Op::GetPropThis(_, c)
            | Op::GetPropLocal(_, _, c) => {
                site.cache = chunk.jit_cache_ptr(c);
                site.preferred = chunk.jit_cache_preferred(c);
                if site.preferred.is_none() && !matches!(chunk.jit_ops()[pc], Op::GetMethod(..)) {
                    site.own_pair = chunk.jit_own_pair(c);
                }
                if let Op::GetPropLocal(_, n, _) | Op::GetProp(n, _) | Op::GetPropThis(n, _) =
                    chunk.jit_ops()[pc]
                {
                    site.length = chunk.jit_name(n) == "length";
                }
                if let Op::GetMethod(n, _) = chunk.jit_ops()[pc] {
                    let name = chunk.jit_name(n);
                    site.array = !name.as_bytes().first().is_some_and(u8::is_ascii_digit);
                    site.math = match name {
                        "random" => Some(crate::bytecode::INTRINSIC_MATH_RANDOM),
                        "floor" => Some(crate::builtins::scalar::FLOOR),
                        "sqrt" => Some(crate::bytecode::INTRINSIC_MATH_SQRT),
                        _ => None,
                    };
                    site.char_at = name == "charAt";
                    site.code_unit = site.char_at || matches!(name, "charCodeAt" | "codePointAt");
                    site.string = site.array && name != "length" && name != "description";
                }
            }
            Op::UpdateProp(n, c, _)
            | Op::SetPropThisDrop(n, c)
            | Op::SetPropLocalDrop(_, n, c)
            | Op::SetProp(n, c)
            | Op::SetPropDrop(n, c)
            | Op::AppendProp(n, c) => {
                // Indexed keys must also maintain the numeric element mirror.
                if !chunk
                    .jit_name(n)
                    .as_bytes()
                    .first()
                    .is_some_and(u8::is_ascii_digit)
                {
                    site.cache = chunk.jit_cache_ptr(c);
                    site.preferred = chunk.jit_cache_preferred(c).filter(|s| s.depth == 0);
                    if site.preferred.is_none() {
                        site.own_pair = chunk.jit_own_pair(c);
                    }
                }
            }
            Op::Call(_, c) | Op::CallWithThis(_, c) if !chunk.dynamic_inline_location(pc) => {
                site.cache = chunk.jit_call_cache_ptr(c);
                // The owning Chunk pins this immutable static chain. Dynamic
                // inline frames are excluded by the match guard above.
                site.caller_frame = chunk.inline_location(pc) as usize;
            }
            Op::InlineGuard(t, _) if !chunk.inline_closure_target(t) => {
                let target = chunk.jit_inline_target(t);
                site.guard = Some(Guard {
                    frame_slots: chunk.inline_slots(t),
                    expected: target.expected,
                    env: target.expected_env,
                    argc: target.argc,
                    check_this: target.check_this,
                });
            }
            _ => {}
        }
        site
    }
}

pub(in crate::jit) enum Source<'a> {
    Live(&'a Chunk),
    Owned(Snapshot),
}

pub(in crate::jit) struct Snapshot {
    pub(super) closure_loop: Option<usize>,
    pub(super) closure_sum: Option<crate::bytecode::closure_sum::Plan>,
    numeric_arity: Option<usize>,
    ops: Vec<Op>,
    sites: Vec<Site>,
    constants: Vec<Option<(u64, u64)>>,
    leaves: Vec<(usize, Leaf)>,
    closure_reads: Vec<(usize, super::closure_read::Read)>,
}

impl Source<'_> {
    // Only copy the frame eligibility decision to the background worker.
    // The worker never follows the live chunk or any site's IC address.
    pub(super) fn numeric_arity(&self) -> Option<usize> {
        match self {
            Self::Live(c) => c.jit_no_activation().then(|| c.jit_frame().0),
            Self::Owned(s) => s.numeric_arity,
        }
    }
    pub(in crate::jit) fn jit_ops(&self) -> &[Op] {
        match self {
            Self::Live(c) => c.jit_ops(),
            Self::Owned(s) => &s.ops,
        }
    }
    pub(in crate::jit) fn site(&self, pc: usize) -> Site {
        match self {
            Self::Live(c) => Site::read(c, pc),
            Self::Owned(s) => s.sites[pc],
        }
    }
    pub(super) fn leaf(&self, pc: usize) -> Option<Leaf> {
        match self {
            Self::Live(c) => Leaf::capture(c, pc),
            Self::Owned(s) => s
                .leaves
                .iter()
                .find(|(at, _)| *at == pc)
                .map(|(_, leaf)| leaf.clone()),
        }
    }
    pub(super) fn closure_read(&self, pc: usize) -> Option<super::closure_read::Read> {
        match self {
            Self::Live(c) => super::closure_read::Read::capture(c, pc),
            Self::Owned(s) => s
                .closure_reads
                .iter()
                .find(|(at, _)| *at == pc)
                .map(|(_, read)| *read),
        }
    }
    pub(in crate::jit) fn constant(&self, k: u32) -> Option<(u64, u64)> {
        match self {
            Self::Live(c) => c.jit_const_copyable(k).then(|| c.jit_const_bits(k)),
            Self::Owned(s) => s.constants[k as usize],
        }
    }
    pub(in crate::jit) fn jit_const_num(&self, k: u32) -> Option<u64> {
        match self.constant(k) {
            Some((4, bits)) => Some(bits),
            _ => None,
        }
    }
}

struct Job {
    last_uses: super::LastUses,
    source: Snapshot,
    layout: JitLayout,
    ilayout: InterpLayout,
    entries: Option<super::ProbeAddresses>,
    reply: mpsc::Sender<Image>,
}

fn worker() -> Option<&'static mpsc::SyncSender<Job>> {
    static QUEUE: OnceLock<Option<mpsc::SyncSender<Job>>> = OnceLock::new();
    QUEUE
        .get_or_init(|| {
            let (tx, rx) = mpsc::sync_channel::<Job>(8);
            std::thread::Builder::new()
                .name("lumen-jit".into())
                .spawn(move || {
                    for job in rx {
                        let image = emit_code(
                            &Source::Owned(job.source),
                            &job.last_uses,
                            &job.layout,
                            &job.ilayout,
                            job.entries,
                        );
                        let _ = job.reply.send(image);
                    }
                })
                .ok()?;
            Some(tx)
        })
        .as_ref()
}

pub(crate) struct Pending {
    reply: mpsc::Receiver<Image>,
    probes: Option<Rc<PropProbes>>,
    max_stack: usize,
}

/// None means keep executing bytecode. A disconnected or full queue falls
/// back to synchronous compilation, never a blocking wait on the worker.
pub(crate) fn poll_or_start(
    chunk: &Chunk,
    layout: &JitLayout,
    ilayout: &InterpLayout,
) -> Option<Option<JitCode>> {
    let mut pending = chunk.pending_jit.borrow_mut();
    if let Some(job) = pending.as_ref() {
        match job.reply.try_recv() {
            Ok(image) => {
                let job = pending.take().unwrap();
                return Some(install(image, job.max_stack, job.probes));
            }
            Err(mpsc::TryRecvError::Empty) => return None,
            Err(mpsc::TryRecvError::Disconnected) => {
                pending.take();
                return Some(super::compile(chunk, layout, ilayout));
            }
        }
    }
    let Some(queue) = worker() else {
        return Some(super::compile(chunk, layout, ilayout));
    };
    let Some((max_stack, probes, last_uses)) = super::prepare(chunk, layout, ilayout) else {
        return Some(None);
    };
    let ops = chunk.jit_ops();
    let live = Source::Live(chunk);
    let mut constants = Vec::new();
    for &op in ops {
        if let Op::Const(k) = op {
            if k as usize >= constants.len() {
                constants.resize(k as usize + 1, None);
            }
            constants[k as usize] = live.constant(k);
        }
    }
    let leaves = if chunk.has_view_feedback() {
        (0..ops.len())
            .filter_map(|pc| live.leaf(pc).map(|leaf| (pc, leaf)))
            .take(16)
            .collect()
    } else {
        Vec::new()
    };
    let source = Snapshot {
        closure_loop: chunk.closure_loop().map(|p| p as *const _ as usize),
        closure_sum: crate::bytecode::closure_sum::Plan::build(chunk),
        numeric_arity: live.numeric_arity(),
        leaves,
        ops: ops.to_vec(),
        sites: (0..ops.len()).map(|pc| live.site(pc)).collect(),
        constants,
        closure_reads: (0..ops.len())
            .filter_map(|pc| live.closure_read(pc).map(|r| (pc, r)))
            .collect(),
    };
    let (tx, rx) = mpsc::channel();
    let entries = probes.as_deref().map(PropProbes::addresses);
    let job = Job {
        last_uses,
        source,
        layout: *layout,
        ilayout: *ilayout,
        entries,
        reply: tx,
    };
    if let Err(err) = queue.try_send(job) {
        let (mpsc::TrySendError::Full(job) | mpsc::TrySendError::Disconnected(job)) = err;
        return Some(install(
            emit_code(&live, &job.last_uses, layout, ilayout, entries),
            max_stack,
            probes,
        ));
    }
    *pending = Some(Box::new(Pending {
        reply: rx,
        probes,
        max_stack,
    }));
    None
}

#[cfg(test)]
mod tests {
    use crate::{
        bytecode::Tier,
        value::{Callable, Value},
        Completion, Engine,
    };

    #[test]
    fn publishes_on_owner_thread_and_keeps_live_cache_addresses() {
        let mut engine = Engine::new();
        engine.set_tier(Tier::Jit);
        engine.set_tier_threshold(1);
        let body = "o.x+=1;".repeat(50);
        let source = format!("function hot(o){{{body} return Math.sqrt(o.x);}} hot({{x:14}})");
        let check = |engine: &mut Engine, source: &str| {
            assert!(matches!(engine.eval(source,false).unwrap(),Completion::Value(v) if v=="8"));
        };
        check(&mut engine, &source);
        check(&mut engine, "hot({x:14})");
        let env = engine.interp.global_env.clone();
        let Ok(Value::Obj(obj)) = engine.interp.get_var("hot", &env) else {
            panic!()
        };
        let func = {
            let object = obj.borrow();
            let Callable::User(user) = &object.call else {
                panic!()
            };
            user.func.clone()
        };
        let chunk = func.code.get().unwrap().as_ref().unwrap();
        assert!((128..=8192).contains(&chunk.jit_ops().len()));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while chunk.jit.get().is_none() {
            assert!(
                std::time::Instant::now() < deadline,
                "no compilation result"
            );
            check(&mut engine, "hot({x:14})");
            std::thread::yield_now();
        }
        assert!(chunk.jit.get().unwrap().is_some());
        assert!(chunk.pending_jit.borrow().is_none());
        check(&mut engine, "hot({other:1,x:14})");
        check(&mut engine, "hot({x:14})");
    }
}
