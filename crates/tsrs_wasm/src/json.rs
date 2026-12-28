// The JSON diagnostics reply: Go's `DiagnosticResponse` (the API's wire format: UTF-16 offsets, ECMA line / UTF-16
// character positions, up to four source lines). Kept apart from tsrs_api so that the module does not link the API
// server; a test checks it against `tsrs_api::diagnostics::diagnostic_responses` byte for byte.

use std::sync::Mutex;
use tsrs_ast::{Diagnostic, SourceFile};
use tsrs_core::json::{JsonMap, Value};
use tsrs_diagnostics::Category;

fn category_number(c: Category) -> f64 {
    match c {
        Category::Warning => 0.0,
        Category::Error => 1.0,
        Category::Suggestion => 2.0,
        Category::Message => 3.0,
    }
}

struct Obj(JsonMap);

impl Obj {
    fn new() -> Obj {
        Obj(JsonMap::new())
    }

    fn set(mut self, key: &str, value: Value) -> Obj {
        self.0.insert(key.to_string(), value);
        self
    }

    fn build(self) -> Value {
        Value::Object(self.0)
    }
}

fn num(v: impl Into<f64>) -> Value {
    Value::Number(v.into())
}

fn source_lines(file: &SourceFile<'_>, first_line: usize, last_line: usize) -> Option<Value> {
    let line_map = file.ecma_line_map();
    if line_map.is_empty() {
        return None;
    }
    let lines: Vec<usize> = if last_line - first_line >= 4 {
        vec![first_line, first_line + 1, last_line - 1, last_line]
    } else {
        (first_line..=last_line).collect()
    };
    let text = file.text();
    let mut result = Vec::with_capacity(lines.len());
    result.extend(lines.into_iter().map(|line| {
        let start = line_map[line] as usize;
        let end =
            if (line + 1) < line_map.len() { line_map[line + 1] as usize } else { text.len() };
        Obj::new()
            .set("line", num(u32::try_from(line).expect("line number exceeds u32")))
            .set("text", Value::String(text[start..end].to_string()))
            .build()
    }));
    Some(Value::Array(result))
}

fn diagnostic_response(d: &Diagnostic<'_>) -> Value {
    let file = d.file();
    let pos = d.pos();
    let end = d.end();
    let mut o = Obj::new();
    if let Some(file) = file {
        let len = u32::try_from(file.text().len()).expect("source length exceeds u32");
        let pos = pos.unwrap_or(0).min(len);
        let end = end.unwrap_or(pos).min(len).max(pos);
        let map = file.get_position_map();
        let (start_line, start_char) =
            tsrs_scanner::get_ecma_line_and_utf16_character_of_position(&*file, pos);
        let (end_line, end_char) =
            tsrs_scanner::get_ecma_line_and_utf16_character_of_position(&*file, end);
        o = o
            .set("fileName", Value::String(file.file_name().to_string()))
            .set("pos", num(map.utf8_to_utf16(pos)))
            .set("end", num(map.utf8_to_utf16(end)))
            .set(
                "startPosition",
                Obj::new()
                    .set("line", num(u32::try_from(start_line).expect("line number exceeds u32")))
                    .set("character", num(start_char))
                    .build(),
            )
            .set(
                "endPosition",
                Obj::new()
                    .set("line", num(u32::try_from(end_line).expect("line number exceeds u32")))
                    .set("character", num(end_char))
                    .build(),
            );
        if let Some(lines) = source_lines(&file, start_line, end_line) {
            o = o.set("sourceLines", lines);
        }
    } else {
        o = o
            .set("pos", num(pos.map_or(-1, |value| i32::try_from(value).unwrap_or(i32::MAX))))
            .set("end", num(end.map_or(-1, |value| i32::try_from(value).unwrap_or(i32::MAX))));
    }
    o = o.set("code", num(d.code())).set("category", num(category_number(d.category())));
    if !d.source().is_empty() {
        o = o.set("source", Value::String(d.source().to_string()));
    }
    o = o.set("text", Value::String(d.localize()));
    if d.reports_unnecessary() {
        o = o.set("reportsUnnecessary", Value::Bool(true));
    }
    if d.reports_deprecated() {
        o = o.set("reportsDeprecated", Value::Bool(true));
    }
    let chain = d.message_chain();
    if !chain.is_empty() {
        o = o.set(
            "messageChain",
            Value::Array(chain.iter().map(|c| diagnostic_response(c)).collect()),
        );
    }
    let related = d.related_information();
    if !related.is_empty() {
        o = o.set(
            "relatedInformation",
            Value::Array(related.iter().map(|r| diagnostic_response(r)).collect()),
        );
    }
    o.build()
}

/// A JSON array in report order. Only the encoded bytes survive a callback.
pub struct Reply(Mutex<Option<String>>);

impl Reply {
    pub fn new() -> Self {
        Self(Mutex::new(Some(String::from("["))))
    }

    pub fn push(&self, diagnostic: &Diagnostic<'_>) {
        let mut reply = self.0.lock().unwrap();
        if let Some(out) = reply.as_mut() {
            if out.len() > 1 {
                out.push(',');
            }
            if tsrs_core::json::write_compact(out, &diagnostic_response(diagnostic)).is_err() {
                // As for a failed marshal of the full array, discard the whole reply.
                *reply = None;
            }
        }
    }

    pub fn finish(&self) -> Vec<u8> {
        let Some(mut out) = self.0.lock().unwrap().take() else {
            return b"[]".to_vec();
        };
        out.push(']');
        out.into_bytes()
    }
}
