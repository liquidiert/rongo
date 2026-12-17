//! Schema analysis over a sample of documents, like Compass' Schema tab.
//!
//! Every field path is reported with how often it is present, which BSON types
//! it holds and a few example values. Nested documents are flattened into
//! dotted paths; elements of arrays are reported under `path[]`.

use crate::shell::{to_shell_string_inline, type_name};
use bson::{Bson, Document};
use std::collections::HashMap;

const MAX_SAMPLES: usize = 3;
const MAX_SAMPLE_CHARS: usize = 60;

#[derive(Debug, Clone, PartialEq)]
pub struct TypeCount {
    pub name: &'static str,
    pub count: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FieldStats {
    /// Dotted path, `[]` marks array elements.
    pub path: String,
    pub depth: usize,
    /// Number of parent values that had this field.
    pub count: usize,
    /// Number of parent values this field could have appeared in.
    pub parent_count: usize,
    /// Types, most frequent first.
    pub types: Vec<TypeCount>,
    pub samples: Vec<String>,
}

impl FieldStats {
    pub fn presence(&self) -> f64 {
        if self.parent_count == 0 { 0.0 } else { self.count as f64 / self.parent_count as f64 }
    }

    /// Share of each type among the values seen, as fractions.
    pub fn type_shares(&self) -> Vec<(&'static str, f64)> {
        let total: usize = self.types.iter().map(|t| t.count).sum();
        self.types
            .iter()
            .map(|t| (t.name, if total == 0 { 0.0 } else { t.count as f64 / total as f64 }))
            .collect()
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Schema {
    pub sampled: usize,
    pub fields: Vec<FieldStats>,
}

#[derive(Default)]
struct Acc {
    order: Vec<String>,
    fields: HashMap<String, Entry>,
}

#[derive(Default)]
struct Entry {
    depth: usize,
    count: usize,
    parent_count: usize,
    types: Vec<(&'static str, usize)>,
    samples: Vec<String>,
}

impl Acc {
    fn entry(&mut self, path: &str, depth: usize) -> &mut Entry {
        if !self.fields.contains_key(path) {
            self.order.push(path.to_string());
            self.fields.insert(path.to_string(), Entry { depth, ..Default::default() });
        }
        self.fields.get_mut(path).unwrap()
    }

    /// Walk one document; `prefix` is the path of the document itself.
    fn document(&mut self, doc: &Document, prefix: &str, depth: usize) {
        for (key, value) in doc {
            let path = if prefix.is_empty() { key.clone() } else { format!("{prefix}.{key}") };
            self.entry(&path, depth).count += 1;
            self.value(&path, value, depth);
        }
    }

    fn value(&mut self, path: &str, value: &Bson, depth: usize) {
        let name = type_name(value);
        let entry = self.entry(path, depth);
        match entry.types.iter_mut().find(|(n, _)| *n == name) {
            Some((_, c)) => *c += 1,
            None => entry.types.push((name, 1)),
        }
        if !matches!(value, Bson::Document(_) | Bson::Array(_)) && entry.samples.len() < MAX_SAMPLES {
            let mut s = to_shell_string_inline(value);
            if s.chars().count() > MAX_SAMPLE_CHARS {
                s = s.chars().take(MAX_SAMPLE_CHARS).collect::<String>() + "…";
            }
            if !entry.samples.contains(&s) {
                entry.samples.push(s);
            }
        }
        match value {
            Bson::Document(sub) => self.document(sub, path, depth + 1),
            Bson::Array(items) => {
                let elem = format!("{path}[]");
                let n = items.len();
                if n > 0 {
                    let e = self.entry(&elem, depth + 1);
                    e.count += n;
                    e.parent_count += n;
                }
                for item in items {
                    self.value(&elem, item, depth + 1);
                }
            }
            _ => {}
        }
    }

    fn finish(mut self, sampled: usize) -> Schema {
        // Parent opportunities: top-level fields could appear in every sampled
        // document; a nested field in every Document value of its parent.
        let doc_counts: HashMap<String, usize> = self
            .fields
            .iter()
            .map(|(p, e)| {
                let docs = e.types.iter().find(|(n, _)| *n == "Document").map(|(_, c)| *c).unwrap_or(0);
                (p.clone(), docs)
            })
            .collect();
        for (path, entry) in self.fields.iter_mut() {
            if path.ends_with("[]") {
                continue;
            }
            entry.parent_count = match path.rfind('.') {
                None => sampled,
                Some(ix) => doc_counts.get(&path[..ix]).copied().unwrap_or(entry.count),
            };
        }
        let fields = self
            .order
            .iter()
            .map(|path| {
                let e = self.fields.remove(path).unwrap();
                let mut types: Vec<TypeCount> =
                    e.types.into_iter().map(|(name, count)| TypeCount { name, count }).collect();
                types.sort_by_key(|t| std::cmp::Reverse(t.count));
                FieldStats {
                    path: path.clone(),
                    depth: e.depth,
                    count: e.count,
                    parent_count: e.parent_count.max(e.count),
                    types,
                    samples: e.samples,
                }
            })
            .collect::<Vec<_>>();
        let mut fields = fields;
        // Group children under their parents while keeping first-seen order.
        fields.sort_by_key(|f| sort_key(&f.path, &self.order));
        Schema { sampled, fields }
    }
}

/// Sort key that keeps children right after their parent, each level in
/// first-seen order: the first-seen positions of every ancestor path.
fn sort_key(path: &str, order: &[String]) -> Vec<usize> {
    let pos = |p: &str| order.iter().position(|o| o == p).unwrap_or(usize::MAX);
    let mut key = Vec::new();
    for (ix, c) in path.char_indices() {
        if c == '.' || c == '[' {
            if ix > 0 && !path[..ix].ends_with(']') || c == '[' {
                key.push(pos(&path[..ix]));
            }
        } else if c == ']' {
            key.push(pos(&path[..=ix]));
        }
    }
    if !path.ends_with(']') {
        key.push(pos(path));
    }
    key
}

pub fn analyze(docs: &[Document]) -> Schema {
    let mut acc = Acc::default();
    for doc in docs {
        acc.document(doc, "", 0);
    }
    acc.finish(docs.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use bson::doc;

    #[test]
    fn counts_presence_types_and_nesting() {
        let docs = vec![
            doc! {"_id": 1, "name": "a", "addr": {"city": "B", "zip": 1}, "tags": ["x", 1]},
            doc! {"_id": 2, "name": 5, "addr": {"city": "C"}},
            doc! {"_id": 3, "addr": "unknown"},
            doc! {"_id": 4, "name": "d"},
        ];
        let s = analyze(&docs);
        assert_eq!(s.sampled, 4);
        let get = |p: &str| s.fields.iter().find(|f| f.path == p).unwrap_or_else(|| panic!("{p}"));

        let name = get("name");
        assert_eq!((name.count, name.parent_count), (3, 4));
        assert_eq!(name.types[0], TypeCount { name: "String", count: 2 });
        assert_eq!(name.types[1], TypeCount { name: "Int32", count: 1 });

        let city = get("addr.city");
        assert_eq!((city.count, city.parent_count), (2, 2));
        let zip = get("addr.zip");
        assert_eq!((zip.count, zip.parent_count), (1, 2));
        assert!((zip.presence() - 0.5).abs() < 1e-9);

        let tags = get("tags[]");
        assert_eq!(tags.count, 2);
        assert_eq!(tags.types.len(), 2);

        let order: Vec<&str> = s.fields.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(order, ["_id", "name", "addr", "addr.city", "addr.zip", "tags", "tags[]"]);
    }

    #[test]
    fn samples_are_short_and_distinct() {
        let long = "x".repeat(200);
        let docs = vec![doc! {"a": &long}, doc! {"a": &long}, doc! {"a": "b"}];
        let s = analyze(&docs);
        let a = &s.fields[0];
        assert_eq!(a.samples.len(), 2);
        assert!(a.samples[0].ends_with('…'));
    }
}
