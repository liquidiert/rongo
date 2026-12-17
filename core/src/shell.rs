//! Parse and print MongoDB shell syntax, the way Compass and mongosh accept it.
//!
//! The parser takes relaxed JavaScript object literals: unquoted keys, single or
//! double quoted strings, trailing commas, comments, regex literals and the usual
//! shell constructors (`ObjectId("…")`, `ISODate("…")`, `NumberLong(…)`, …).
//! Canonical/relaxed Extended JSON wrappers such as `{"$oid": "…"}` are also
//! understood, so JSON copied from anywhere pastes in fine.
//!
//! The printer emits the same syntax, so a printed document parses back to an
//! identical value with identical BSON types. That round trip is what the
//! document editor relies on.

use base64::Engine as _;
use bson::{
    Binary, Bson, DateTime, Decimal128, Document, Regex, Timestamp, oid::ObjectId,
    spec::BinarySubtype,
};
use std::fmt::Write as _;
use std::ops::Range;
use std::str::FromStr;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError {
    pub message: String,
    /// Byte offset into the input.
    pub offset: usize,
}

impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} (at character {})", self.message, self.offset + 1)
    }
}

impl std::error::Error for ParseError {}

type PResult<T> = Result<T, ParseError>;

/// Parse a single value.
pub fn parse_value(input: &str) -> PResult<Bson> {
    let mut p = Parser { src: input, pos: 0 };
    p.skip_ws()?;
    let value = p.value()?;
    p.skip_ws()?;
    if p.pos < p.src.len() {
        return Err(p.err("unexpected trailing input"));
    }
    Ok(value)
}

/// Parse a document. An empty or whitespace-only input is the empty document,
/// which is what an empty filter box means in Compass.
pub fn parse_document(input: &str) -> PResult<Document> {
    if input.trim().is_empty() {
        return Ok(Document::new());
    }
    match parse_value(input)? {
        Bson::Document(doc) => Ok(doc),
        other => Err(ParseError {
            message: format!("expected a document {{ … }}, found {}", type_name(&other)),
            offset: 0,
        }),
    }
}

/// Parse an array of documents (an aggregation pipeline, a batch insert).
/// A single document is accepted as a one-element array.
pub fn parse_document_array(input: &str) -> PResult<Vec<Document>> {
    if input.trim().is_empty() {
        return Ok(Vec::new());
    }
    match parse_value(input)? {
        Bson::Document(doc) => Ok(vec![doc]),
        Bson::Array(items) => items
            .into_iter()
            .enumerate()
            .map(|(ix, item)| match item {
                Bson::Document(doc) => Ok(doc),
                other => Err(ParseError {
                    message: format!("element {ix} is {}, expected a document", type_name(&other)),
                    offset: 0,
                }),
            })
            .collect(),
        other => Err(ParseError {
            message: format!("expected an array of documents, found {}", type_name(&other)),
            offset: 0,
        }),
    }
}

/// Human readable BSON type name, as Compass shows it.
pub fn type_name(value: &Bson) -> &'static str {
    match value {
        Bson::Double(_) => "Double",
        Bson::String(_) => "String",
        Bson::Array(_) => "Array",
        Bson::Document(_) => "Document",
        Bson::Boolean(_) => "Boolean",
        Bson::Null => "Null",
        Bson::RegularExpression(_) => "RegExp",
        Bson::JavaScriptCode(_) => "Code",
        Bson::JavaScriptCodeWithScope(_) => "CodeWithScope",
        Bson::Int32(_) => "Int32",
        Bson::Int64(_) => "Int64",
        Bson::Timestamp(_) => "Timestamp",
        Bson::Binary(b) if b.subtype == BinarySubtype::Uuid => "UUID",
        Bson::Binary(_) => "Binary",
        Bson::ObjectId(_) => "ObjectId",
        Bson::DateTime(_) => "Date",
        Bson::Symbol(_) => "Symbol",
        Bson::Decimal128(_) => "Decimal128",
        Bson::Undefined => "Undefined",
        Bson::MaxKey => "MaxKey",
        Bson::MinKey => "MinKey",
        Bson::DbPointer(_) => "DBPointer",
    }
}

struct Parser<'a> {
    src: &'a str,
    pos: usize,
}

impl<'a> Parser<'a> {
    fn err(&self, message: impl Into<String>) -> ParseError {
        ParseError { message: message.into(), offset: self.pos }
    }

    fn peek(&self) -> Option<char> {
        self.src[self.pos..].chars().next()
    }

    fn bump(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.pos += c.len_utf8();
        Some(c)
    }

    fn eat(&mut self, c: char) -> bool {
        if self.peek() == Some(c) {
            self.pos += c.len_utf8();
            true
        } else {
            false
        }
    }

    fn expect(&mut self, c: char) -> PResult<()> {
        self.skip_ws()?;
        if self.eat(c) {
            Ok(())
        } else {
            match self.peek() {
                Some(found) => Err(self.err(format!("expected '{c}', found '{found}'"))),
                None => Err(self.err(format!("expected '{c}', found end of input"))),
            }
        }
    }

    fn skip_ws(&mut self) -> PResult<()> {
        loop {
            let rest = &self.src[self.pos..];
            if let Some(c) = rest.chars().next().filter(|c| c.is_whitespace()) {
                self.pos += c.len_utf8();
            } else if rest.starts_with("//") {
                self.pos += rest.find('\n').unwrap_or(rest.len());
            } else if let Some(body) = rest.strip_prefix("/*") {
                match body.find("*/") {
                    Some(end) => self.pos += end + 4,
                    None => return Err(self.err("unterminated comment")),
                }
            } else {
                return Ok(());
            }
        }
    }

    fn value(&mut self) -> PResult<Bson> {
        self.skip_ws()?;
        match self.peek() {
            None => Err(self.err("expected a value, found end of input")),
            Some('{') => self.object(),
            Some('[') => self.array(),
            Some('"') | Some('\'') => Ok(Bson::String(self.string()?)),
            Some('/') => self.regex(),
            Some(c) if c == '-' || c == '+' || c == '.' || c.is_ascii_digit() => self.number(),
            Some(c) if is_ident_start(c) => self.word(),
            Some(c) => Err(self.err(format!("unexpected character '{c}'"))),
        }
    }

    fn object(&mut self) -> PResult<Bson> {
        self.expect('{')?;
        let mut doc = Document::new();
        loop {
            self.skip_ws()?;
            if self.eat('}') {
                break;
            }
            let key_pos = self.pos;
            let key = self.key()?;
            self.expect(':')?;
            let value = self.value()?;
            if doc.contains_key(&key) {
                return Err(ParseError { message: format!("duplicate key \"{key}\""), offset: key_pos });
            }
            doc.insert(key, value);
            self.skip_ws()?;
            if self.eat(',') {
                continue;
            }
            self.expect('}')?;
            break;
        }
        Ok(unwrap_extended_json(doc))
    }

    fn key(&mut self) -> PResult<String> {
        match self.peek() {
            Some('"') | Some('\'') => self.string(),
            Some(c) if is_ident_start(c) || c.is_ascii_digit() => {
                let start = self.pos;
                while self.peek().is_some_and(|c| is_ident_char(c) || c == '.') {
                    self.bump();
                }
                Ok(self.src[start..self.pos].to_string())
            }
            Some(c) => Err(self.err(format!("expected a field name, found '{c}'"))),
            None => Err(self.err("expected a field name, found end of input")),
        }
    }

    fn array(&mut self) -> PResult<Bson> {
        self.expect('[')?;
        let mut items = Vec::new();
        loop {
            self.skip_ws()?;
            if self.eat(']') {
                break;
            }
            items.push(self.value()?);
            self.skip_ws()?;
            if self.eat(',') {
                continue;
            }
            self.expect(']')?;
            break;
        }
        Ok(Bson::Array(items))
    }

    fn string(&mut self) -> PResult<String> {
        let quote = self.bump().ok_or_else(|| self.err("expected a string"))?;
        let mut out = String::new();
        loop {
            let c = self.bump().ok_or_else(|| self.err("unterminated string"))?;
            match c {
                c if c == quote => return Ok(out),
                '\\' => {
                    let esc = self.bump().ok_or_else(|| self.err("unterminated string"))?;
                    match esc {
                        'n' => out.push('\n'),
                        't' => out.push('\t'),
                        'r' => out.push('\r'),
                        'b' => out.push('\u{8}'),
                        'f' => out.push('\u{c}'),
                        'v' => out.push('\u{b}'),
                        '0' => out.push('\0'),
                        'u' => out.push(self.unicode_escape()?),
                        '\n' => {}
                        other => out.push(other),
                    }
                }
                c => out.push(c),
            }
        }
    }

    fn hex4(&mut self) -> PResult<u32> {
        let start = self.pos;
        let digits = self.src.get(start..start + 4).ok_or_else(|| self.err("bad \\u escape"))?;
        let v = u32::from_str_radix(digits, 16).map_err(|_| self.err("bad \\u escape"))?;
        self.pos += 4;
        Ok(v)
    }

    fn unicode_escape(&mut self) -> PResult<char> {
        if self.eat('{') {
            let start = self.pos;
            while self.peek().is_some_and(|c| c.is_ascii_hexdigit()) {
                self.bump();
            }
            let v = u32::from_str_radix(&self.src[start..self.pos], 16)
                .map_err(|_| self.err("bad \\u{…} escape"))?;
            self.expect('}')?;
            return char::from_u32(v).ok_or_else(|| self.err("invalid code point"));
        }
        let hi = self.hex4()?;
        if (0xD800..0xDC00).contains(&hi) && self.src[self.pos..].starts_with("\\u") {
            self.pos += 2;
            let lo = self.hex4()?;
            let cp = 0x10000 + ((hi - 0xD800) << 10) + (lo.wrapping_sub(0xDC00) & 0x3FF);
            return char::from_u32(cp).ok_or_else(|| self.err("invalid surrogate pair"));
        }
        Ok(char::from_u32(hi).unwrap_or('\u{FFFD}'))
    }

    fn regex(&mut self) -> PResult<Bson> {
        self.bump(); // '/'
        let mut pattern = String::new();
        let mut in_class = false;
        loop {
            let c = self.bump().ok_or_else(|| self.err("unterminated regular expression"))?;
            match c {
                '\\' => {
                    pattern.push('\\');
                    pattern.push(self.bump().ok_or_else(|| self.err("unterminated regular expression"))?);
                }
                '[' => {
                    in_class = true;
                    pattern.push(c);
                }
                ']' => {
                    in_class = false;
                    pattern.push(c);
                }
                '/' if !in_class => break,
                '\n' => return Err(self.err("unterminated regular expression")),
                c => pattern.push(c),
            }
        }
        let start = self.pos;
        while self.peek().is_some_and(|c| c.is_ascii_alphabetic()) {
            self.bump();
        }
        let options = sorted_flags(&self.src[start..self.pos]);
        Ok(Bson::RegularExpression(Regex { pattern, options }))
    }

    fn number(&mut self) -> PResult<Bson> {
        let start = self.pos;
        let negative = if self.eat('-') {
            true
        } else {
            self.eat('+');
            false
        };
        let rest = &self.src[self.pos..];
        if rest.starts_with("Infinity") {
            self.pos += "Infinity".len();
            return Ok(Bson::Double(if negative { f64::NEG_INFINITY } else { f64::INFINITY }));
        }
        if rest.starts_with("0x") || rest.starts_with("0X") {
            self.pos += 2;
            let hs = self.pos;
            while self.peek().is_some_and(|c| c.is_ascii_hexdigit()) {
                self.bump();
            }
            let v = i64::from_str_radix(&self.src[hs..self.pos], 16).map_err(|_| self.err("bad hex number"))?;
            return Ok(int_bson(if negative { -v } else { v }));
        }
        let mut is_float = false;
        while let Some(c) = self.peek() {
            match c {
                '0'..='9' | '_' => {}
                '.' => is_float = true,
                'e' | 'E' => {
                    is_float = true;
                    self.bump();
                    if matches!(self.peek(), Some('+') | Some('-')) {
                        self.bump();
                    }
                    continue;
                }
                _ => break,
            }
            self.bump();
        }
        let text: String = self.src[start..self.pos].chars().filter(|c| *c != '_').collect();
        if is_float {
            text.parse::<f64>().map(Bson::Double).map_err(|_| ParseError { message: format!("bad number '{text}'"), offset: start })
        } else {
            match text.parse::<i64>() {
                Ok(v) => Ok(int_bson(v)),
                Err(_) => text
                    .parse::<f64>()
                    .map(Bson::Double)
                    .map_err(|_| ParseError { message: format!("bad number '{text}'"), offset: start }),
            }
        }
    }

    fn ident(&mut self) -> &'a str {
        let start = self.pos;
        while self.peek().is_some_and(is_ident_char) {
            self.bump();
        }
        &self.src[start..self.pos]
    }

    /// Keywords and constructor calls.
    fn word(&mut self) -> PResult<Bson> {
        let start = self.pos;
        let mut name = self.ident();
        if name == "new" {
            self.skip_ws()?;
            name = self.ident();
        }
        match name {
            "true" => return Ok(Bson::Boolean(true)),
            "false" => return Ok(Bson::Boolean(false)),
            "null" => return Ok(Bson::Null),
            "undefined" => return Ok(Bson::Undefined),
            "NaN" => return Ok(Bson::Double(f64::NAN)),
            "Infinity" => return Ok(Bson::Double(f64::INFINITY)),
            "MinKey" | "MaxKey" => {
                // `MinKey` and `MinKey()` are both accepted.
                self.skip_ws()?;
                if self.eat('(') {
                    self.expect(')')?;
                }
                return Ok(if name == "MinKey" { Bson::MinKey } else { Bson::MaxKey });
            }
            _ => {}
        }
        self.skip_ws()?;
        if !self.eat('(') {
            return Err(ParseError { message: format!("unknown identifier '{name}'"), offset: start });
        }
        let mut args = Vec::new();
        loop {
            self.skip_ws()?;
            if self.eat(')') {
                break;
            }
            args.push(self.value()?);
            self.skip_ws()?;
            if self.eat(',') {
                continue;
            }
            self.expect(')')?;
            break;
        }
        construct(name, args).map_err(|message| ParseError { message, offset: start })
    }
}

fn is_ident_start(c: char) -> bool {
    c.is_alphabetic() || c == '_' || c == '$'
}

fn is_ident_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

fn int_bson(v: i64) -> Bson {
    match i32::try_from(v) {
        Ok(v) => Bson::Int32(v),
        Err(_) => Bson::Int64(v),
    }
}

fn sorted_flags(flags: &str) -> String {
    let mut f: Vec<char> = flags.chars().collect();
    f.sort_unstable();
    f.dedup();
    f.into_iter().collect()
}

fn arg_str(args: &[Bson], ix: usize, ctor: &str) -> Result<String, String> {
    match args.get(ix) {
        Some(Bson::String(s)) => Ok(s.clone()),
        Some(other) => Err(format!("{ctor}() expects a string, got {}", type_name(other))),
        None => Err(format!("{ctor}() expects a string argument")),
    }
}

fn arg_i64(args: &[Bson], ix: usize, ctor: &str) -> Result<i64, String> {
    match args.get(ix) {
        Some(Bson::Int32(v)) => Ok(*v as i64),
        Some(Bson::Int64(v)) => Ok(*v),
        Some(Bson::Double(v)) if v.fract() == 0.0 => Ok(*v as i64),
        Some(Bson::String(s)) => s.trim().parse().map_err(|_| format!("{ctor}(): '{s}' is not an integer")),
        Some(other) => Err(format!("{ctor}() expects an integer, got {}", type_name(other))),
        None => Err(format!("{ctor}() expects an integer argument")),
    }
}

fn parse_date(s: &str) -> Result<DateTime, String> {
    let s = s.trim();
    if let Ok(d) = DateTime::parse_rfc3339_str(s) {
        return Ok(d);
    }
    // Accept the shorter forms people type: "2024-01-31", "2024-01-31T10:00",
    // "2024-01-31T10:00:00" (UTC assumed, like mongosh).
    let candidates = [format!("{s}T00:00:00Z"), format!("{s}:00Z"), format!("{s}Z")];
    candidates
        .iter()
        .find_map(|c| DateTime::parse_rfc3339_str(c).ok())
        .ok_or_else(|| format!("'{s}' is not a valid ISO-8601 date"))
}

fn construct(name: &str, args: Vec<Bson>) -> Result<Bson, String> {
    Ok(match name {
        "ObjectId" | "ObjectID" => {
            if args.is_empty() {
                Bson::ObjectId(ObjectId::new())
            } else {
                let s = arg_str(&args, 0, name)?;
                Bson::ObjectId(ObjectId::parse_str(s.trim()).map_err(|_| format!("'{s}' is not a valid ObjectId"))?)
            }
        }
        "ISODate" | "Date" => match args.first() {
            None => Bson::DateTime(DateTime::now()),
            Some(Bson::String(s)) => Bson::DateTime(parse_date(s)?),
            Some(Bson::Int32(_) | Bson::Int64(_) | Bson::Double(_)) => {
                Bson::DateTime(DateTime::from_millis(arg_i64(&args, 0, name)?))
            }
            Some(other) => return Err(format!("{name}() cannot take {}", type_name(other))),
        },
        "NumberInt" | "Int32" => {
            let v = arg_i64(&args, 0, name)?;
            Bson::Int32(i32::try_from(v).map_err(|_| format!("{v} does not fit in Int32"))?)
        }
        "NumberLong" | "Long" => Bson::Int64(arg_i64(&args, 0, name)?),
        "Double" => match args.first() {
            Some(Bson::Int32(v)) => Bson::Double(*v as f64),
            Some(Bson::Int64(v)) => Bson::Double(*v as f64),
            Some(Bson::Double(v)) => Bson::Double(*v),
            Some(Bson::String(s)) => Bson::Double(s.trim().parse().map_err(|_| format!("'{s}' is not a number"))?),
            _ => return Err("Double() expects a number".into()),
        },
        "NumberDecimal" | "Decimal128" => {
            let text = match args.first() {
                Some(Bson::String(s)) => s.clone(),
                Some(Bson::Int32(v)) => v.to_string(),
                Some(Bson::Int64(v)) => v.to_string(),
                Some(Bson::Double(v)) => v.to_string(),
                _ => return Err(format!("{name}() expects a string")),
            };
            Bson::Decimal128(Decimal128::from_str(text.trim()).map_err(|_| format!("'{text}' is not a valid decimal"))?)
        }
        "Timestamp" => match args.first() {
            Some(Bson::Document(d)) => Bson::Timestamp(Timestamp {
                time: d.get("t").and_then(Bson::as_i64).or_else(|| d.get("t").and_then(Bson::as_i32).map(i64::from)).unwrap_or(0) as u32,
                increment: d.get("i").and_then(Bson::as_i64).or_else(|| d.get("i").and_then(Bson::as_i32).map(i64::from)).unwrap_or(0) as u32,
            }),
            _ => Bson::Timestamp(Timestamp {
                time: arg_i64(&args, 0, name)? as u32,
                increment: arg_i64(&args, 1, name).unwrap_or(0) as u32,
            }),
        },
        "UUID" => {
            let s = arg_str(&args, 0, name)?;
            let hex: String = s.chars().filter(|c| *c != '-').collect();
            if hex.len() != 32 {
                return Err(format!("'{s}' is not a valid UUID"));
            }
            let bytes = (0..16)
                .map(|i| u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16))
                .collect::<Result<Vec<u8>, _>>()
                .map_err(|_| format!("'{s}' is not a valid UUID"))?;
            Bson::Binary(Binary { subtype: BinarySubtype::Uuid, bytes })
        }
        "BinData" | "Binary" => {
            let subtype = arg_i64(&args, 0, name)?;
            let data = arg_str(&args, 1, name)?;
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(data.trim())
                .map_err(|_| "BinData() expects base64 data".to_string())?;
            Bson::Binary(Binary { subtype: BinarySubtype::from(subtype as u8), bytes })
        }
        "RegExp" | "BSONRegExp" => Bson::RegularExpression(Regex {
            pattern: arg_str(&args, 0, name)?,
            options: sorted_flags(&arg_str(&args, 1, name).unwrap_or_default()),
        }),
        "Code" => Bson::JavaScriptCode(arg_str(&args, 0, name)?),
        "MinKey" => Bson::MinKey,
        "MaxKey" => Bson::MaxKey,
        other => return Err(format!("unknown constructor '{other}()'")),
    })
}

/// Turn Extended JSON wrappers (`{"$oid": …}`, `{"$date": …}`, …) into the
/// values they stand for. Anything else is returned unchanged.
fn unwrap_extended_json(doc: Document) -> Bson {
    if doc.len() == 1 {
        let (key, value) = doc.iter().next().unwrap();
        let converted = match (key.as_str(), value) {
            ("$oid", Bson::String(s)) => ObjectId::parse_str(s).ok().map(Bson::ObjectId),
            ("$date", Bson::String(s)) => parse_date(s).ok().map(Bson::DateTime),
            ("$date", Bson::Int64(ms)) => Some(Bson::DateTime(DateTime::from_millis(*ms))),
            ("$date", Bson::Int32(ms)) => Some(Bson::DateTime(DateTime::from_millis(*ms as i64))),
            ("$date", Bson::Document(d)) => d
                .get("$numberLong")
                .and_then(Bson::as_str)
                .and_then(|s| s.parse().ok())
                .map(|ms| Bson::DateTime(DateTime::from_millis(ms))),
            ("$numberLong", Bson::String(s)) => s.parse().ok().map(Bson::Int64),
            ("$numberInt", Bson::String(s)) => s.parse().ok().map(Bson::Int32),
            ("$numberDouble", Bson::String(s)) => match s.as_str() {
                "Infinity" => Some(Bson::Double(f64::INFINITY)),
                "-Infinity" => Some(Bson::Double(f64::NEG_INFINITY)),
                "NaN" => Some(Bson::Double(f64::NAN)),
                s => s.parse().ok().map(Bson::Double),
            },
            ("$numberDecimal", Bson::String(s)) => Decimal128::from_str(s).ok().map(Bson::Decimal128),
            ("$uuid", Bson::String(s)) => construct("UUID", vec![Bson::String(s.clone())]).ok(),
            ("$minKey", _) => Some(Bson::MinKey),
            ("$maxKey", _) => Some(Bson::MaxKey),
            ("$undefined", Bson::Boolean(true)) => Some(Bson::Undefined),
            _ => None,
        };
        if let Some(v) = converted {
            return v;
        }
    }
    // `{$regex, $options}` deliberately stays a document: it is also a valid
    // query operator, and the server reads both spellings the same way.
    Bson::Document(doc)
}

// ---------------------------------------------------------------------------
// Printing
// ---------------------------------------------------------------------------

/// Token classes the UI colors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Token {
    Key,
    String,
    Number,
    Keyword,
    Constructor,
    Punctuation,
}

/// Printed text plus the byte ranges of each colored token.
#[derive(Debug, Default, Clone)]
pub struct Printed {
    pub text: String,
    pub tokens: Vec<(Range<usize>, Token)>,
}

impl Printed {
    fn push(&mut self, token: Token, s: &str) {
        let start = self.text.len();
        self.text.push_str(s);
        if !s.is_empty() {
            self.tokens.push((start..self.text.len(), token));
        }
    }

    fn plain(&mut self, s: &str) {
        self.text.push_str(s);
    }
}

/// Print a document over multiple lines with two-space indentation.
pub fn print_document(doc: &Document) -> Printed {
    let mut out = Printed::default();
    print_doc(&mut out, doc, 0, true);
    out
}

/// Print a value on one line.
pub fn print_value_inline(value: &Bson) -> Printed {
    let mut out = Printed::default();
    print_val(&mut out, value, 0, false);
    out
}

pub fn to_shell_string(doc: &Document) -> String {
    print_document(doc).text
}

pub fn to_shell_string_inline(value: &Bson) -> String {
    print_value_inline(value).text
}

pub fn docs_to_shell_array(docs: &[Document]) -> String {
    let mut out = Printed::default();
    print_val(&mut out, &Bson::Array(docs.iter().cloned().map(Bson::Document).collect()), 0, true);
    out.text
}

fn indent(out: &mut Printed, level: usize) {
    for _ in 0..level {
        out.plain("  ");
    }
}

fn is_plain_key(key: &str) -> bool {
    let mut chars = key.chars();
    matches!(chars.next(), Some(c) if is_ident_start(c)) && chars.all(is_ident_char)
}

fn quote(s: &str) -> String {
    // serde_json escaping is exactly JSON's, which our parser reads.
    serde_json::to_string(s).unwrap_or_else(|_| format!("\"{s}\""))
}

fn print_doc(out: &mut Printed, doc: &Document, level: usize, pretty: bool) {
    if doc.is_empty() {
        out.push(Token::Punctuation, "{}");
        return;
    }
    out.push(Token::Punctuation, "{");
    let len = doc.len();
    for (ix, (key, value)) in doc.iter().enumerate() {
        if pretty {
            out.plain("\n");
            indent(out, level + 1);
        } else {
            out.plain(" ");
        }
        if is_plain_key(key) {
            out.push(Token::Key, key);
        } else {
            out.push(Token::Key, &quote(key));
        }
        out.push(Token::Punctuation, ":");
        out.plain(" ");
        print_val(out, value, level + 1, pretty);
        if ix + 1 < len {
            out.push(Token::Punctuation, ",");
        }
    }
    if pretty {
        out.plain("\n");
        indent(out, level);
    } else {
        out.plain(" ");
    }
    out.push(Token::Punctuation, "}");
}

fn print_double(v: f64) -> String {
    if v.is_nan() {
        "NaN".into()
    } else if v.is_infinite() {
        if v > 0.0 { "Infinity".into() } else { "-Infinity".into() }
    } else if v.fract() == 0.0 && v.abs() < 1e16 {
        // Keep the decimal point so it parses back as a Double, not an Int32.
        format!("{v:.1}")
    } else {
        let s = format!("{v}");
        if s.contains(['.', 'e', 'E']) { s } else { format!("{s}.0") }
    }
}

fn call(out: &mut Printed, name: &str, arg: &str, arg_token: Token) {
    out.push(Token::Constructor, name);
    out.push(Token::Punctuation, "(");
    out.push(arg_token, arg);
    out.push(Token::Punctuation, ")");
}

fn print_val(out: &mut Printed, value: &Bson, level: usize, pretty: bool) {
    match value {
        Bson::Document(doc) => print_doc(out, doc, level, pretty),
        Bson::Array(items) => {
            if items.is_empty() {
                out.push(Token::Punctuation, "[]");
                return;
            }
            // Short arrays of scalars stay on one line, like mongosh.
            let scalar = items.iter().all(|i| !matches!(i, Bson::Document(_) | Bson::Array(_)));
            let inline = !pretty || (scalar && items.len() <= 8);
            out.push(Token::Punctuation, "[");
            for (ix, item) in items.iter().enumerate() {
                if inline {
                    if ix > 0 {
                        out.plain(" ");
                    }
                } else {
                    out.plain("\n");
                    indent(out, level + 1);
                }
                print_val(out, item, level + 1, pretty);
                if ix + 1 < items.len() {
                    out.push(Token::Punctuation, ",");
                }
            }
            if !inline {
                out.plain("\n");
                indent(out, level);
            }
            out.push(Token::Punctuation, "]");
        }
        Bson::String(s) => out.push(Token::String, &quote(s)),
        Bson::Int32(v) => out.push(Token::Number, &v.to_string()),
        Bson::Int64(v) => call(out, "NumberLong", &v.to_string(), Token::Number),
        Bson::Double(v) => out.push(Token::Number, &print_double(*v)),
        Bson::Decimal128(d) => call(out, "NumberDecimal", &quote(&d.to_string()), Token::String),
        Bson::Boolean(b) => out.push(Token::Keyword, if *b { "true" } else { "false" }),
        Bson::Null => out.push(Token::Keyword, "null"),
        Bson::Undefined => out.push(Token::Keyword, "undefined"),
        Bson::ObjectId(oid) => call(out, "ObjectId", &quote(&oid.to_hex()), Token::String),
        Bson::DateTime(dt) => match dt.try_to_rfc3339_string() {
            Ok(s) => call(out, "ISODate", &quote(&s), Token::String),
            Err(_) => call(out, "Date", &dt.timestamp_millis().to_string(), Token::Number),
        },
        Bson::Timestamp(ts) => {
            out.push(Token::Constructor, "Timestamp");
            out.push(Token::Punctuation, "(");
            out.push(Token::Number, &ts.time.to_string());
            out.push(Token::Punctuation, ",");
            out.plain(" ");
            out.push(Token::Number, &ts.increment.to_string());
            out.push(Token::Punctuation, ")");
        }
        Bson::RegularExpression(re) => {
            // A pattern containing an unescaped '/' or newline cannot be a literal.
            if re.pattern.contains('\n') || has_unescaped_slash(&re.pattern) {
                out.push(Token::Constructor, "RegExp");
                out.push(Token::Punctuation, "(");
                out.push(Token::String, &quote(&re.pattern));
                out.push(Token::Punctuation, ",");
                out.plain(" ");
                out.push(Token::String, &quote(&re.options));
                out.push(Token::Punctuation, ")");
            } else {
                out.push(Token::String, &format!("/{}/{}", re.pattern, re.options));
            }
        }
        Bson::Binary(bin) if bin.subtype == BinarySubtype::Uuid && bin.bytes.len() == 16 => {
            let b = &bin.bytes;
            let mut s = String::new();
            for (i, byte) in b.iter().enumerate() {
                if matches!(i, 4 | 6 | 8 | 10) {
                    s.push('-');
                }
                let _ = write!(s, "{byte:02x}");
            }
            call(out, "UUID", &quote(&s), Token::String);
        }
        Bson::Binary(bin) => {
            out.push(Token::Constructor, "BinData");
            out.push(Token::Punctuation, "(");
            out.push(Token::Number, &u8::from(bin.subtype).to_string());
            out.push(Token::Punctuation, ",");
            out.plain(" ");
            out.push(Token::String, &quote(&base64::engine::general_purpose::STANDARD.encode(&bin.bytes)));
            out.push(Token::Punctuation, ")");
        }
        Bson::JavaScriptCode(code) => call(out, "Code", &quote(code), Token::String),
        Bson::JavaScriptCodeWithScope(c) => call(out, "Code", &quote(&c.code), Token::String),
        Bson::MinKey => call(out, "MinKey", "", Token::Number),
        Bson::MaxKey => call(out, "MaxKey", "", Token::Number),
        Bson::Symbol(s) => out.push(Token::String, &quote(s)),
        Bson::DbPointer(_) => out.push(Token::Keyword, "DBPointer(…)"),
    }
}

fn has_unescaped_slash(pattern: &str) -> bool {
    let mut escaped = false;
    for c in pattern.chars() {
        match c {
            '\\' if !escaped => escaped = true,
            '/' if !escaped => return true,
            _ => escaped = false,
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use bson::doc;

    #[test]
    fn parses_relaxed_shell_syntax() {
        let d = parse_document(
            r#"{ name: 'Ada', "age": {$gte: 30, $lt: 40.5}, tags: ["a", 'b',], // comment
                 _id: ObjectId("64b7f0c2a1b2c3d4e5f60718"), at: ISODate("2024-01-31"),
                 n: NumberLong(5), big: 3000000000, d: NumberDecimal("1.10"),
                 re: /^ad\/a$/i, nothing: null, /* block */ ok: true }"#,
        )
        .unwrap();
        assert_eq!(d.get_str("name").unwrap(), "Ada");
        assert_eq!(d.get_document("age").unwrap(), &doc! {"$gte": 30, "$lt": 40.5});
        assert_eq!(d.get("n"), Some(&Bson::Int64(5)));
        assert_eq!(d.get("big"), Some(&Bson::Int64(3_000_000_000)));
        assert!(matches!(d.get("at"), Some(Bson::DateTime(_))));
        assert_eq!(
            d.get("re"),
            Some(&Bson::RegularExpression(Regex { pattern: "^ad\\/a$".into(), options: "i".into() }))
        );
        assert_eq!(d.get_object_id("_id").unwrap().to_hex(), "64b7f0c2a1b2c3d4e5f60718");
    }

    #[test]
    fn empty_filter_is_empty_document() {
        assert_eq!(parse_document("  ").unwrap(), Document::new());
        assert_eq!(parse_document("{}").unwrap(), Document::new());
    }

    #[test]
    fn extended_json_is_understood() {
        let d = parse_document(
            r#"{"_id": {"$oid": "64b7f0c2a1b2c3d4e5f60718"}, "n": {"$numberLong": "7"}, "t": {"$date": "2020-01-01T00:00:00Z"}}"#,
        )
        .unwrap();
        assert!(matches!(d.get("_id"), Some(Bson::ObjectId(_))));
        assert_eq!(d.get("n"), Some(&Bson::Int64(7)));
        assert!(matches!(d.get("t"), Some(Bson::DateTime(_))));
    }

    #[test]
    fn round_trips_every_type() {
        let original = doc! {
            "_id": ObjectId::parse_str("64b7f0c2a1b2c3d4e5f60718").unwrap(),
            "s": "quote \" and \n newline",
            "i": 1,
            "l": Bson::Int64(2),
            "f": 1.0,
            "f2": 2.5,
            "dec": Bson::Decimal128(Decimal128::from_str("12.340").unwrap()),
            "b": true,
            "nul": Bson::Null,
            "date": DateTime::from_millis(1_700_000_000_123),
            "ts": Timestamp { time: 5, increment: 9 },
            "re": Regex { pattern: "a/b".into(), options: "im".into() },
            "re2": Regex { pattern: "^x".into(), options: "".into() },
            "uuid": Binary { subtype: BinarySubtype::Uuid, bytes: (0u8..16).collect() },
            "bin": Binary { subtype: BinarySubtype::Generic, bytes: vec![1, 2, 3] },
            "arr": [1, "two", { "three": [3] }],
            "nested": { "deep": { "er": [] } },
            "weird key": 1,
            "a.b": 2,
            "min": Bson::MinKey,
            "max": Bson::MaxKey,
            "empty": {},
        };
        let printed = to_shell_string(&original);
        let parsed = parse_document(&printed).unwrap_or_else(|e| panic!("{e}\n{printed}"));
        assert_eq!(parsed, original, "\n{printed}");
        let inline = to_shell_string_inline(&Bson::Document(original.clone()));
        assert_eq!(parse_document(&inline).unwrap(), original);
    }

    #[test]
    fn tokens_cover_printed_text() {
        let p = print_document(&doc! {"a": "x", "b": 1});
        assert!(p.tokens.iter().any(|(r, t)| *t == Token::Key && &p.text[r.clone()] == "a"));
        assert!(p.tokens.iter().any(|(r, t)| *t == Token::String && &p.text[r.clone()] == "\"x\""));
        assert!(p.tokens.iter().any(|(r, t)| *t == Token::Number && &p.text[r.clone()] == "1"));
    }

    #[test]
    fn errors_point_at_the_problem() {
        let e = parse_document("{a: 1,, }").unwrap_err();
        assert_eq!(e.offset, 6);
        assert!(parse_document("{a: foo}").unwrap_err().message.contains("foo"));
        assert!(parse_document("[1]").is_err());
        assert!(parse_document("{a: 1, a: 2}").unwrap_err().message.contains("duplicate"));
    }

    #[test]
    fn pipelines_parse() {
        let p = parse_document_array("[{$match: {a: 1}}, {$limit: 5}]").unwrap();
        assert_eq!(p.len(), 2);
        assert_eq!(parse_document_array("{$count: 'n'}").unwrap().len(), 1);
        assert!(parse_document_array("[1]").is_err());
    }
}
