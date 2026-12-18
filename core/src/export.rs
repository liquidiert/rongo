//! Exporting query results to files.
//!
//! - JSON: an array of documents in relaxed Extended JSON, what Compass and
//!   `mongoexport --jsonArray` write by default. Readable; small Int64 values
//!   read back as Int32 and Double precision follows JSON.
//! - Canonical JSON: canonical Extended JSON, every value with its exact
//!   BSON type, for a lossless round trip.
//! - CSV: one column per field path; nested documents become dotted columns
//!   (`address.city`), arrays are written as JSON in a single cell.

use bson::{Bson, Document};
use std::collections::HashSet;
use std::io::{self, Write};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Json,
    JsonCanonical,
    Csv,
}

impl Format {
    pub fn extension(self) -> &'static str {
        match self {
            Format::Json | Format::JsonCanonical => "json",
            Format::Csv => "csv",
        }
    }
}

/// Writes a JSON array one document at a time.
pub struct JsonWriter<W: Write> {
    out: W,
    count: u64,
    canonical: bool,
}

impl<W: Write> JsonWriter<W> {
    pub fn new(mut out: W, canonical: bool) -> io::Result<Self> {
        out.write_all(b"[")?;
        Ok(Self { out, count: 0, canonical })
    }

    pub fn write(&mut self, doc: Document) -> io::Result<()> {
        self.out.write_all(if self.count == 0 { b"\n" } else { b",\n" })?;
        let value = if self.canonical {
            Bson::Document(doc).into_canonical_extjson()
        } else {
            Bson::Document(doc).into_relaxed_extjson()
        };
        serde_json::to_writer(&mut self.out, &value)?;
        self.count += 1;
        Ok(())
    }

    pub fn finish(mut self) -> io::Result<u64> {
        self.out.write_all(if self.count == 0 { b"]\n" } else { b"\n]\n" })?;
        self.out.flush()?;
        Ok(self.count)
    }
}

/// Collects the CSV header: every field path, in first-seen order.
#[derive(Default)]
pub struct CsvColumns {
    order: Vec<String>,
    seen: HashSet<String>,
}

impl CsvColumns {
    pub fn add(&mut self, doc: &Document) {
        let mut paths = Vec::new();
        flatten(doc, "", &mut |path, _| paths.push(path));
        for path in paths {
            if self.seen.insert(path.clone()) {
                self.order.push(path);
            }
        }
    }

    pub fn into_vec(self) -> Vec<String> {
        self.order
    }
}

/// Writes CSV rows for a fixed set of columns.
pub struct CsvWriter<W: Write> {
    out: W,
    columns: Vec<String>,
    count: u64,
}

impl<W: Write> CsvWriter<W> {
    pub fn new(mut out: W, columns: Vec<String>) -> io::Result<Self> {
        write_row(&mut out, columns.iter().map(String::as_str))?;
        Ok(Self { out, columns, count: 0 })
    }

    pub fn write(&mut self, doc: &Document) -> io::Result<()> {
        let mut cells = vec![String::new(); self.columns.len()];
        flatten(doc, "", &mut |path, value| {
            if let Some(ix) = self.columns.iter().position(|c| *c == path) {
                cells[ix] = cell(value);
            }
        });
        write_row(&mut self.out, cells.iter().map(String::as_str))?;
        self.count += 1;
        Ok(())
    }

    pub fn finish(mut self) -> io::Result<u64> {
        self.out.flush()?;
        Ok(self.count)
    }
}

/// Calls `f` for every leaf: nested documents are descended into, everything
/// else (arrays included) is a leaf.
fn flatten(doc: &Document, prefix: &str, f: &mut dyn FnMut(String, &Bson)) {
    for (key, value) in doc {
        let path = if prefix.is_empty() { key.clone() } else { format!("{prefix}.{key}") };
        match value {
            Bson::Document(sub) if !sub.is_empty() => flatten(sub, &path, f),
            _ => f(path, value),
        }
    }
}

/// The text of one CSV cell.
fn cell(value: &Bson) -> String {
    match value {
        Bson::Null | Bson::Undefined => String::new(),
        Bson::String(s) => s.clone(),
        Bson::Boolean(b) => b.to_string(),
        Bson::Int32(v) => v.to_string(),
        Bson::Int64(v) => v.to_string(),
        Bson::Double(v) => v.to_string(),
        Bson::Decimal128(d) => d.to_string(),
        Bson::ObjectId(oid) => oid.to_hex(),
        Bson::DateTime(dt) => dt.try_to_rfc3339_string().unwrap_or_else(|_| dt.timestamp_millis().to_string()),
        other => serde_json::to_string(&other.clone().into_relaxed_extjson()).unwrap_or_default(),
    }
}

fn write_row<'a>(out: &mut impl Write, cells: impl Iterator<Item = &'a str>) -> io::Result<()> {
    let mut first = true;
    for c in cells {
        if !first {
            out.write_all(b",")?;
        }
        first = false;
        if c.contains([',', '"', '\n', '\r']) || c.starts_with(' ') || c.ends_with(' ') {
            write!(out, "\"{}\"", c.replace('"', "\"\""))?;
        } else {
            out.write_all(c.as_bytes())?;
        }
    }
    out.write_all(b"\r\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use bson::{DateTime, doc, oid::ObjectId};

    fn docs() -> Vec<Document> {
        vec![
            doc! {"_id": ObjectId::parse_str("64b7f0c2a1b2c3d4e5f60718").unwrap(), "name": "Ada, \"the\" first", "address": {"city": "Berlin"}, "tags": ["a", "b"]},
            doc! {"_id": 2, "n": Bson::Int64(5), "address": {"city": "Köln", "zip": "50667"}, "at": DateTime::from_millis(0)},
        ]
    }

    #[test]
    fn json_is_a_relaxed_extjson_array() {
        let mut buf = Vec::new();
        let mut w = JsonWriter::new(&mut buf, false).unwrap();
        for d in docs() {
            w.write(d).unwrap();
        }
        assert_eq!(w.finish().unwrap(), 2);
        let parsed: serde_json::Value = serde_json::from_slice(&buf).unwrap();
        let arr = parsed.as_array().unwrap();
        assert_eq!(arr[0]["_id"]["$oid"], "64b7f0c2a1b2c3d4e5f60718");
        assert_eq!(arr[1]["n"], 5, "relaxed: plain numbers");
        assert_eq!(arr[1]["at"]["$date"], "1970-01-01T00:00:00Z");
    }

    #[test]
    fn canonical_json_round_trips_exact_types() {
        let mut buf = Vec::new();
        let mut w = JsonWriter::new(&mut buf, true).unwrap();
        for d in docs() {
            w.write(d).unwrap();
        }
        w.finish().unwrap();
        let parsed: serde_json::Value = serde_json::from_slice(&buf).unwrap();
        let back: Vec<Document> = parsed
            .as_array()
            .unwrap()
            .iter()
            .map(|v| match Bson::try_from(v.clone()).unwrap() {
                Bson::Document(d) => d,
                _ => panic!("not a document"),
            })
            .collect();
        assert_eq!(back, docs(), "Int64 stays Int64");
    }

    #[test]
    fn empty_json_export_is_an_empty_array() {
        let mut buf = Vec::new();
        JsonWriter::new(&mut buf, false).unwrap().finish().unwrap();
        assert_eq!(serde_json::from_slice::<serde_json::Value>(&buf).unwrap(), serde_json::json!([]));
    }

    #[test]
    fn csv_flattens_and_quotes() {
        let mut cols = CsvColumns::default();
        for d in docs() {
            cols.add(&d);
        }
        let cols = cols.into_vec();
        assert_eq!(cols, ["_id", "name", "address.city", "tags", "n", "address.zip", "at"]);
        let mut buf = Vec::new();
        let mut w = CsvWriter::new(&mut buf, cols).unwrap();
        for d in docs() {
            w.write(&d).unwrap();
        }
        w.finish().unwrap();
        let text = String::from_utf8(buf).unwrap();
        let lines: Vec<&str> = text.split("\r\n").collect();
        assert_eq!(lines[0], "_id,name,address.city,tags,n,address.zip,at");
        assert_eq!(lines[1], r#"64b7f0c2a1b2c3d4e5f60718,"Ada, ""the"" first",Berlin,"[""a"",""b""]",,,"#);
        assert_eq!(lines[2], "2,,Köln,,5,50667,1970-01-01T00:00:00Z");
    }
}
