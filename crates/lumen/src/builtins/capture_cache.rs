//! Reuse global search results without retaining JavaScript objects or input buffers.
use crate::interpreter::Interp;
use crate::regex::{Captures, ReText, Regex};
use crate::value::{Props, Value};
use std::rc::{Rc, Weak};

#[derive(Default)]
pub(crate) struct CaptureCache {
    buckets: Vec<Bucket>,
}

// A few independent offsets often map to the same bucket, particularly on
// regularly spaced input. Replace one entry at a time in round-robin order.
#[derive(Default)]
struct Bucket {
    entries: [Option<Entry>; 4],
    next: usize,
}

struct Entry {
    program: Weak<Regex>,
    text: Weak<ReText>,
    start: usize,
    captures: Option<Captures>,
    template: Option<Rc<Props>>,
}

pub(super) fn items<'a>(
    text: &'a ReText,
    caps: &'a Captures,
) -> impl ExactSizeIterator<Item = Value> + 'a {
    caps.iter().map(|span| match *span {
        Some((a, b)) => Value::Str(text.capture_string(a, b)),
        None => Value::Undefined,
    })
}

impl CaptureCache {
    pub(crate) fn exec(
        &mut self,
        re: &Rc<Regex>,
        text: &Rc<ReText>,
        start: usize,
        materialize: bool,
    ) -> crate::regex::Search<(Captures, Option<Rc<Props>>)> {
        if !re.cacheable_global_search() {
            if start == 0 {
                return Ok(re.initial_captures(text)?.map(|caps| (caps, None)));
            }
            return Ok(re.exec_text_shared(text, start)?.map(|caps| (caps, None)));
        }
        const BUCKETS: usize = 128;
        if self.buckets.is_empty() {
            self.buckets.resize_with(BUCKETS, Bucket::default);
        }
        let subject = Rc::as_ptr(text);
        let program = Rc::as_ptr(re);
        let hash =
            start.wrapping_mul(0x9e3779b9) ^ (subject as usize >> 4) ^ (program as usize >> 4);
        let bucket = &mut self.buckets[(hash ^ (hash >> 16)) % BUCKETS];
        // Weak handles prevent address reuse. The exact starting element is
        // required even on a hit because lastIndex can be assigned manually.
        for entry in bucket.entries.iter_mut().flatten() {
            if entry.start != start
                || entry.text.as_ptr() != subject
                || entry.program.as_ptr() != program
            {
                continue;
            }
            let Some(caps) = entry.captures.as_ref() else {
                return Ok(None);
            };
            // Only repeated searches merit a template. Bound the retained text,
            // including potentially overlapping captures inside lookarounds.
            if !materialize {
                return Ok(Some((caps.clone(), None)));
            }
            if entry.template.is_none()
                && Interp::compact_builtin_arrays()
                && caps.len() <= Props::INLINE_CAPACITY
                && caps.iter().flatten().all(|(a, b)| b - a <= 64)
            {
                entry.template = Some(Rc::new(Props::packed_array_from_values(items(text, caps))));
            }
            return Ok(Some((caps.clone(), entry.template.clone())));
        }
        let captures = re.exec_text_shared(text, start)?;
        bucket.entries[bucket.next] = Some(Entry {
            program: Rc::downgrade(re),
            text: Rc::downgrade(text),
            start,
            captures: captures.clone(),
            template: None,
        });
        bucket.next = (bucket.next + 1) % bucket.entries.len();
        Ok(captures.map(|caps| (caps, None)))
    }
}
