//! Global-rooted object graph for V8 snapshots. Read storage directly so getters
//! and user-defined collection iterators cannot run during traversal.
use super::{Interp, Rc, Value};
use crate::value::Exotic;

impl Interp {
    pub fn heap_graph(&self) -> Value {
        let num = |n: usize| Value::Num(n as f64);
        let mut strings = vec![Value::str("(root)"), Value::str("globalThis")];
        let mut nodes = vec![num(0), num(0), num(1), num(0), num(1), num(0), num(0)];
        let mut edges = vec![num(3), num(1), num(7)];
        let mut queue = vec![self.global.clone()];
        let mut ids = crate::fasthash::FastMap::default();
        ids.insert(Rc::as_ptr(&self.global), 1usize);
        let mut cursor = 0;
        while cursor < queue.len() {
            let obj = queue[cursor].clone();
            cursor += 1;
            let data = self.map_data.get(&(Rc::as_ptr(&obj) as usize));
            let b = obj.borrow();
            let name = match data {
                Some(d) => d.kind().name(),
                None if cursor == 1 => "global",
                None if matches!(b.exotic, Exotic::Array) => "Array",
                None => "Object",
            };
            let start = edges.len();
            let mut link = |label: &str, value: &Value, internal: bool| {
                let Value::Obj(child) = value else { return };
                let id = ids.entry(Rc::as_ptr(child)).or_insert_with(|| {
                    queue.push(child.clone());
                    queue.len()
                });
                let (kind, index) = if let Some(i) = label
                    .parse::<u32>()
                    .ok()
                    .filter(|i| !internal && i.to_string() == label)
                {
                    (1, i as usize)
                } else {
                    strings.push(Value::from_string(label.to_owned()));
                    (if internal { 3 } else { 2 }, strings.len() - 1)
                };
                edges.extend([num(kind), num(index), num(*id * 7)]);
            };
            for key in b.props.keys() {
                if let Some(p) = b.props.get(&key) {
                    link(&key, &p.value(), false);
                }
            }
            if let Some(d) = data.filter(|d| !d.is_weak()) {
                for (i, (key, value)) in d.iter().enumerate() {
                    if name == "Map" {
                        link(&format!("key {i}"), key, true);
                    }
                    link(&format!("value {i}"), value, true);
                }
            }
            strings.push(Value::str(name));
            nodes.extend([
                num(3),
                num(strings.len() - 1),
                num(cursor * 2 + 1),
                num(128),
                num((edges.len() - start) / 3),
                num(0),
                num(0),
            ]);
        }
        self.make_array(vec![
            self.make_array(nodes),
            self.make_array(edges),
            self.make_array(strings),
        ])
    }
}
