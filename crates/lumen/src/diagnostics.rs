//! File diagnostics are kept separate from the JS-visible stack and message.
//! The source is the same immutable backing used by Function.prototype.toString.
use crate::ast::SharedSource;
use crate::interpreter::Interp;
use crate::value::{Exotic, Value};
use std::cell::OnceCell;
use std::fmt::Write;
use std::rc::Rc;

pub(crate) struct SourceFile {
    path: String,
    pub source: SharedSource,
    pub prefix: usize,
    pub end: usize,
    lines: OnceCell<Vec<usize>>,
}

/// Statement starts for one program or function, indexed in execution order.
pub(crate) struct Locations {
    pub file: Rc<SourceFile>,
    pub offsets: Vec<u32>,
}

impl Locations {
    pub fn new(path: &str, text: &str, prefix: usize, len: usize) -> Self {
        Self {
            file: Rc::new(SourceFile {
                path: path.to_owned(),
                source: SharedSource::text(text.to_owned()),
                prefix,
                end: prefix + len,
                lines: OnceCell::new(),
            }),
            offsets: Vec::new(),
        }
    }

    pub fn nested(file: &Rc<SourceFile>) -> Self {
        Self {
            file: file.clone(),
            offsets: Vec::new(),
        }
    }

    fn push(
        &self,
        frames: &mut Vec<FileFrame>,
        offset: u32,
        name: Option<Rc<str>>,
        depth: usize,
        limit: usize,
    ) {
        // Several nested blocks can unwind from the same activation. Keep the
        // innermost statement and still distinguish recursive function calls.
        if frames.len() < limit
            && !frames.last().is_some_and(|previous| {
                previous.depth == depth && Rc::ptr_eq(&previous.file, &self.file)
            })
        {
            frames.push(FileFrame {
                file: self.file.clone(),
                offset,
                name,
                depth,
            });
        }
    }

    pub fn syntax(&self, error: &crate::parser::ParseError) -> String {
        let mut text = String::new();
        let await_hint = error.message == crate::parser::TOP_LEVEL_AWAIT;
        self.file
            .write_excerpt(&mut text, error.offset, if await_hint { 5 } else { 1 });
        if await_hint {
            text.push_str(if self.file.prefix == 0 {
                "\nhelp: run with --module"
            } else {
                "\nhelp: use an ES module (.mjs)"
            });
        }
        text
    }
}

impl SourceFile {
    pub(crate) fn line(&self, offset: u32) -> usize {
        let src = self.source.range(self.prefix, self.end);
        let pos = (offset as usize).clamp(self.prefix, self.end) - self.prefix;
        // Index once on the first diagnostic, even for a deep stack in a bundle.
        let lines = self.lines.get_or_init(|| {
            let mut starts = vec![0];
            for (index, c) in src.char_indices() {
                if matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}') {
                    if c == '\n' && src[..index].ends_with('\r') {
                        starts.pop();
                    }
                    starts.push(index + c.len_utf8());
                }
            }
            starts
        });
        lines.partition_point(|start| *start <= pos)
    }

    fn position(&self, offset: u32) -> (usize, usize, &str, &str) {
        let src = self.source.range(self.prefix, self.end);
        let pos = (offset as usize).clamp(self.prefix, self.end) - self.prefix;
        let line = self.line(offset);
        let lines = self.lines.get().unwrap();
        let start = lines[line - 1];
        let prefix = src.get(start..pos).unwrap_or("");
        let source_line = src[start..]
            .split(['\n', '\r', '\u{2028}', '\u{2029}'])
            .next()
            .unwrap_or("");
        (line, prefix.chars().count() + 1, source_line, prefix)
    }

    fn write_excerpt(&self, text: &mut String, offset: u32, width: usize) {
        let (line, column, source_line, prefix) = self.position(offset);
        let _ = write!(text, "\n{}:{line}:{column}\n{source_line}\n", self.path);
        text.extend(prefix.chars().map(|c| if c == '\t' { c } else { ' ' }));
        text.push_str(&"^".repeat(width));
    }
}

#[derive(Clone)]
pub(crate) struct FileFrame {
    file: Rc<SourceFile>,
    offset: u32,
    name: Option<Rc<str>>,
    depth: usize,
}

// Standalone engines retain rejected promises until a handler attaches.
// Only embedders drain the queue and inspect the pending values.
#[cfg_attr(not(feature = "embed"), allow(dead_code))]
pub(crate) struct PendingRejection {
    pub promise: Value,
    pub reason: Value,
    // More throws can occur before the host reports a rejected promise.
    #[cfg(feature = "embed")]
    pub primitive_frames: Box<[FileFrame]>,
}

// Primitives cannot carry native Error slots. Keep the current throw's
// context separately so catch bindings still receive the original JS value.
pub(crate) struct PrimitiveTrace {
    value: Value,
    frames: Vec<FileFrame>,
}

impl crate::ast::Expr {
    pub(crate) fn continuation(&self) -> u32 {
        use crate::ast::Expr;
        match self {
            Expr::Ident(name) => name.offset(),
            Expr::Member { offset, .. } | Expr::Index { offset, .. } => *offset,
            Expr::Call { callee, .. } | Expr::New { callee, .. } => callee.continuation(),
            _ => 0,
        }
    }
}

// An expression can fail before we reach a statement boundary. Keep the
// innermost offset until that activation supplies its file and function name.
pub(crate) fn expression_error(error: &crate::interpreter::Abrupt, offset: u32) {
    if offset == 0 {
        return;
    }
    let crate::interpreter::Abrupt::Throw(value) = error else {
        return;
    };
    let Some(object) = value.as_obj() else { return };
    let Ok(mut object) = object.try_borrow_mut() else {
        return;
    };
    if let Exotic::Error(data) = &mut object.exotic {
        data.continuation.get_or_insert(offset);
    }
}

impl Interp {
    #[cfg(feature = "embed")]
    pub(crate) fn primitive_frames(&self, value: &Value) -> Box<[FileFrame]> {
        if value.as_obj().is_none() {
            if let Some(trace) = self.primitive_trace.borrow().as_ref() {
                if crate::builtins::same_value_pub(value, &trace.value) {
                    return trace.frames.clone().into_boxed_slice();
                }
            }
        }
        Box::default()
    }

    pub(crate) fn reset_primitive_trace(&mut self, value: &Value) {
        if value.as_obj().is_none() {
            *self.primitive_trace.get_mut() = None;
        }
    }

    pub(crate) fn record_block_error(
        &self,
        block: &crate::ast::Block,
        index: usize,
        abrupt: &crate::interpreter::Abrupt,
    ) {
        if let (crate::interpreter::Abrupt::Throw(error), Some(loc)) = (abrupt, &block.locations) {
            self.add_file_frame(error, loc, index, true);
        }
    }

    /// Record the innermost statement as a throw unwinds. Do not call
    /// user code (including stack getters) while unwinding.
    pub(crate) fn add_file_frame(
        &self,
        error: &Value,
        locations: &Locations,
        index: usize,
        function: bool,
    ) {
        let Some(&offset) = locations.offsets.get(index) else {
            return;
        };
        let Some(limit) = self.error_stack_limit() else {
            return;
        };
        let name = if function {
            self.current_frame_name()
        } else {
            None
        };
        let Some(object) = error.as_obj() else {
            let mut trace = self.primitive_trace.borrow_mut();
            if trace
                .as_ref()
                .is_some_and(|t| !crate::builtins::same_value_pub(error, &t.value))
            {
                *trace = None;
            }
            let trace = trace.get_or_insert_with(|| PrimitiveTrace {
                value: error.clone(),
                frames: Vec::new(),
            });
            locations.push(&mut trace.frames, offset, name, self.fn_frames.len(), limit);
            return;
        };
        let Ok(mut obj) = object.try_borrow_mut() else {
            return;
        };
        let Exotic::Error(data) = &mut obj.exotic else {
            return;
        };
        let offset = data.continuation.take().unwrap_or(offset);
        locations.push(&mut data.files, offset, name, self.fn_frames.len(), limit);
    }

    /// Append CLI context without reading mutable JS properties or reopening files.
    pub fn append_file_diagnostic(&self, error: &Value, text: &mut String) {
        let Some(object) = error.as_obj() else {
            if let Some(trace) = self.primitive_trace.borrow().as_ref() {
                if crate::builtins::same_value_pub(error, &trace.value) {
                    Self::write_frames(text, &trace.frames, None);
                }
            }
            return;
        };
        let obj = object.borrow();
        let Exotic::Error(data) = &obj.exotic else {
            return;
        };
        Self::write_frames(text, &data.files, data.syntax.as_deref());
    }

    pub(crate) fn write_frames(text: &mut String, frames: &[FileFrame], syntax: Option<&str>) {
        if let Some(syntax) = syntax {
            text.push_str(syntax);
        } else if let Some(frame) = frames.first() {
            frame.file.write_excerpt(text, frame.offset, 1);
        }
        for frame in frames {
            let (line, column, _, _) = frame.file.position(frame.offset);
            let path = &frame.file.path;
            let name = frame.name.as_deref().unwrap_or("<anonymous>");
            let _ = write!(text, "\n    at {name} ({path}:{line}:{column})");
        }
    }

    pub(crate) fn file_syntax_error(
        &self,
        error: crate::parser::ParseError,
        locations: &Locations,
    ) -> Value {
        let suffix = locations.syntax(&error);
        let value = self.make_error("SyntaxError", error.message);
        if let Exotic::Error(data) = &mut value.as_obj().unwrap().borrow_mut().exotic {
            data.syntax = Some(suffix);
        }
        value
    }
}
