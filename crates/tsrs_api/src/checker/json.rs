// Small JSON object builder mirroring Go encoding/json tags (`omitempty`, `omitzero`).

use std::fmt::Write;

use tsrs_checker::LiteralValue;
use tsrs_core::gocompat::{QuoteStyle, quote};
use tsrs_core::jsnum::Number;
use tsrs_core::json::{JsonMap, Value};

use super::host::{CheckerError, CheckerResult};

pub struct Obj {
    map: JsonMap,
}

impl Default for Obj {
    fn default() -> Obj {
        // Most response objects have a handful of fields: start with room for them instead of growing.
        Obj { map: JsonMap::with_capacity(8) }
    }
}

impl Obj {
    pub(crate) fn new() -> Obj {
        Obj::default()
    }

    /// Response field names are literals, which the map borrows.
    pub fn set(&mut self, key: &'static str, value: Value) {
        self.map.insert(key, value);
    }

    pub(crate) fn num(&mut self, key: &'static str, n: f64) {
        self.set(key, Value::Number(n));
    }

    /// `omitzero` numbers (encoding/json v2 `omitempty` would still emit 0).
    pub(crate) fn nonzero(&mut self, key: &'static str, n: f64) {
        if n != 0.0 {
            self.num(key, n);
        }
    }

    /// `omitempty` strings ("" is an empty JSON value under encoding/json v2).
    pub(crate) fn str_nonempty(&mut self, key: &'static str, s: &str) {
        if !s.is_empty() {
            self.set(key, Value::String(s.to_string()));
        }
    }

    /// `omitempty` id slices ([] is an empty JSON value under encoding/json v2).
    pub(crate) fn ids(&mut self, key: &'static str, ids: impl Iterator<Item = f64>) {
        let ids: Vec<Value> = ids.map(Value::Number).collect();
        if !ids.is_empty() {
            self.set(key, Value::Array(ids));
        }
    }

    pub(crate) fn extend(&mut self, other: Obj) {
        self.map.append(other.map);
    }

    pub fn build(self) -> Value {
        Value::Object(self.map)
    }

    /// Emits the fields in `order` (unknown fields keep their relative order at the end).
    pub(crate) fn build_ordered(mut self, order: &[&str]) -> Value {
        // A stable sort: listed fields by their position in `order`, then the others as they were.
        self.map.sort_by_cached_key(|key, _| {
            order.iter().position(|o| *o == key).unwrap_or(order.len())
        });
        Value::Object(self.map)
    }
}

pub fn obj() -> Obj {
    Obj::new()
}

/// Go `literalValueToJSON`.
pub(crate) fn literal_value_to_json(value: Option<LiteralValue>) -> Value {
    match value {
        Some(LiteralValue::String(s)) => Value::String(s.to_string()),
        Some(LiteralValue::Number(n)) => {
            let f = n.0;
            if f.is_infinite() {
                Value::String(if f > 0.0 { "+Infinity" } else { "-Infinity" }.to_string())
            } else if f.is_nan() {
                Value::String("NaN".to_string())
            } else {
                Value::Number(f)
            }
        }
        Some(LiteralValue::Boolean(b)) => Value::Bool(b),
        Some(LiteralValue::BigInt(b)) => Value::String(b.to_string()),
        None => Value::Null,
    }
}

// numberLiteralValueFromJSON decodes a request-direction number literal value
// encoded by the API client, reversing literalValueToJSON's NaN/Infinity string
// encoding for the number case (JSON itself cannot represent those values).
pub(crate) fn number_literal_value_from_json(value: Option<&Value>) -> CheckerResult<Number> {
    match value {
        Some(Value::Number(v)) => Ok(Number(*v)),
        Some(Value::Integer(v)) => Ok(Number(*v as f64)),
        Some(Value::String(v)) => match v.as_str() {
            "+Infinity" => Ok(Number(f64::INFINITY)),
            "-Infinity" => Ok(Number(f64::NEG_INFINITY)),
            "NaN" => Ok(Number(f64::NAN)),
            _ => Err(CheckerError::invalid(format!(
                "invalid number literal value {}",
                quote(v.as_bytes(), QuoteStyle::Go)
            ))),
        },
        _ => Err(CheckerError::invalid(format!(
            "invalid number literal value {}",
            GoValue(value.unwrap_or(&Value::Null))
        ))),
    }
}

/// Go `fmt`'s `%v` of a value encoding/json v2 decoded into `any` (nil, bool, float64, string, `[]any`,
/// `map[string]any`).
struct GoValue<'a>(&'a Value);

impl std::fmt::Display for GoValue<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.0 {
            Value::Null => f.write_str("<nil>"),
            Value::Bool(b) => write!(f, "{b}"),
            Value::Number(n) => f.write_str(&go_format_float(*n)),
            Value::Integer(n) => f.write_str(&go_format_float(*n as f64)),
            Value::String(s) => f.write_str(s),
            Value::Array(items) => {
                f.write_str("[")?;
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        f.write_str(" ")?;
                    }
                    write!(f, "{}", GoValue(item))?;
                }
                f.write_str("]")
            }
            Value::Object(map) => {
                // fmt prints a map with its keys sorted.
                let mut keys: Vec<&str> = map.keys().collect();
                keys.sort_unstable();
                f.write_str("map[")?;
                for (i, key) in keys.into_iter().enumerate() {
                    if i > 0 {
                        f.write_str(" ")?;
                    }
                    write!(f, "{key}:{}", GoValue(&map[key]))?;
                }
                f.write_str("]")
            }
        }
    }
}

/// `strconv.FormatFloat(f, 'g', -1, 64)`, which `%v` uses for a float64 (finite: decoded from JSON).
fn go_format_float(f: f64) -> String {
    if f == 0.0 {
        return if f.is_sign_negative() { "-0" } else { "0" }.to_string();
    }
    let sci = format!("{:e}", f.abs());
    let (mantissa, exp) = sci.split_once('e').unwrap();
    let digits: String = mantissa.chars().filter(|c| *c != '.').collect();
    let exp: i32 = exp.parse().unwrap();
    let mut out = String::new();
    if f < 0.0 {
        out.push('-');
    }
    // Shortest formatting decides between %e and %f with precision 6.
    if !(-4..6).contains(&exp) {
        out.push_str(&digits[..1]);
        if digits.len() > 1 {
            out.push('.');
            out.push_str(&digits[1..]);
        }
        let _ = write!(out, "e{}{:02}", if exp < 0 { '-' } else { '+' }, exp.abs());
    } else if exp < 0 {
        out.push_str("0.");
        out.extend(std::iter::repeat_n('0', (-exp - 1) as usize));
        out.push_str(&digits);
    } else {
        let point = exp as usize + 1;
        if digits.len() <= point {
            out.push_str(&digits);
            out.extend(std::iter::repeat_n('0', point - digits.len()));
        } else {
            out.push_str(&digits[..point]);
            out.push('.');
            out.push_str(&digits[point..]);
        }
    }
    out
}
