//! Function bodies decoded from snapshots can stay encoded until execution or analysis needs them.
use super::Stmt;
use std::cell::{Cell, OnceCell};
use std::ops::{Deref, DerefMut};

// A pending body occupies one pointer even on the ordinary parser path.
// Cloning a pending function must neither force it nor share a take-once cell.
#[derive(Clone)]
enum PendingBody {
    Deferred(crate::snapshot::DeferredBody),
    // A just-written eager loop can reuse the encoder's allocation once.
    // Its AST is already parsed. Do not retain runtime feedback or the file.
    Cold(Vec<u8>),
}

#[derive(Default)]
struct Pending(Cell<Option<Box<PendingBody>>>);

impl Clone for Pending {
    fn clone(&self) -> Self {
        let body = self.0.take();
        let copy = body.clone();
        self.0.set(body);
        Self(Cell::new(copy))
    }
}

impl Pending {
    fn decode(&self) -> Vec<Stmt> {
        // Release this reference to the shared payload as soon as the AST
        // takes over. Any still-lazy children acquire their own references.
        match self.0.take().map(|b| *b) {
            Some(PendingBody::Deferred(body)) => body.decode(),
            Some(PendingBody::Cold(_)) => unreachable!("cold image requires a parsed body"),
            None => Vec::new(),
        }
    }
}

#[derive(Clone, Default)]
pub struct FunctionBody {
    pub(crate) locations: Option<std::rc::Rc<crate::diagnostics::Locations>>,
    pub(crate) native: Option<&'static crate::snapshot::aot::Entry>,
    // Guarded code must never enter the ordinary call caches. Async bodies
    // specialize for direct awaits and synchronous bodies for local classes.
    pub(crate) guarded: OnceCell<Option<std::rc::Rc<crate::bytecode::Chunk>>>,
    parsed: OnceCell<Vec<Stmt>>,
    // Keep the ordinary parsed-body representation small; only cached bodies need this metadata.
    deferred: Pending,
}

impl FunctionBody {
    pub(crate) fn deferred(body: crate::snapshot::DeferredBody) -> Self {
        Self {
            locations: None,
            native: None,
            guarded: OnceCell::new(),
            parsed: OnceCell::new(),
            deferred: Pending(Cell::new(Some(Box::new(PendingBody::Deferred(body))))),
        }
    }

    pub(crate) fn bytecode_image(
        &self,
    ) -> Option<(std::rc::Rc<crate::snapshot::Bytes>, std::ops::Range<usize>)> {
        let body = self.deferred.0.take()?;
        let image = match &*body {
            PendingBody::Deferred(body) => body.image(),
            PendingBody::Cold(_) => None,
        };
        self.deferred.0.set(Some(body));
        image
    }

    pub(crate) fn keep_cold_image(&self, image: Vec<u8>) {
        if self.parsed.get().is_some() {
            self.deferred
                .0
                .set(Some(Box::new(PendingBody::Cold(image))));
        }
    }

    pub(crate) fn take_cold_image(&self) -> Option<Vec<u8>> {
        self.parsed.get()?;
        match *self.deferred.0.take()? {
            PendingBody::Cold(image) => Some(image),
            PendingBody::Deferred(_) => unreachable!("parsed body with deferred AST"),
        }
    }

    fn materialize(&self) -> &Vec<Stmt> {
        self.parsed.get_or_init(|| self.deferred.decode())
    }

    #[cfg(test)]
    pub(crate) fn is_materialized(&self) -> bool {
        self.parsed.get().is_some()
    }
}

impl From<super::Block> for FunctionBody {
    fn from(block: super::Block) -> Self {
        let mut body = Self::from(block.statements);
        body.locations = block.locations;
        body
    }
}

impl From<Vec<Stmt>> for FunctionBody {
    fn from(body: Vec<Stmt>) -> Self {
        Self {
            locations: None,
            native: None,
            guarded: OnceCell::new(),
            parsed: OnceCell::from(body),
            deferred: Pending::default(),
        }
    }
}

impl FromIterator<Stmt> for FunctionBody {
    fn from_iter<T: IntoIterator<Item = Stmt>>(iter: T) -> Self {
        Vec::from_iter(iter).into()
    }
}

impl Deref for FunctionBody {
    type Target = Vec<Stmt>;
    fn deref(&self) -> &Self::Target {
        self.materialize()
    }
}

impl DerefMut for FunctionBody {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.locations = None;
        self.native = None;
        self.guarded.take();
        self.materialize();
        self.deferred.0.take();
        self.parsed.get_mut().expect("body materialized")
    }
}

impl<'a> IntoIterator for &'a FunctionBody {
    type Item = &'a Stmt;
    type IntoIter = std::slice::Iter<'a, Stmt>;
    fn into_iter(self) -> Self::IntoIter {
        self.materialize().iter()
    }
}

impl IntoIterator for FunctionBody {
    type Item = Stmt;
    type IntoIter = std::vec::IntoIter<Stmt>;
    fn into_iter(self) -> Self::IntoIter {
        self.parsed
            .into_inner()
            .unwrap_or_else(|| self.deferred.decode())
            .into_iter()
    }
}

impl std::fmt::Debug for FunctionBody {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.materialize().fmt(f)
    }
}
