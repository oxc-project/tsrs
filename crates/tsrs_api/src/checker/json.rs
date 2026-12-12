// Small JSON object builder mirroring Go encoding/json tags (`omitempty`, `omitzero`).

use tsrs_checker::LiteralValue;
use tsrs_core::gocompat::{QuoteStyle, format_float_g, quote};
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

// Go's encoding/json replaces each invalid byte individually, unlike diagnostics.
pub(crate) fn js_string_for_json(value: &str) -> std::borrow::Cow<'_, str> {
    match tsrs_core::stringutil::js_string_as_wtf8(value) {
        std::borrow::Cow::Borrowed(_) => std::borrow::Cow::Borrowed(value),
        std::borrow::Cow::Owned(bytes) => {
            std::borrow::Cow::Owned(String::from_utf8_lossy(&bytes).into_owned())
        }
    }
}

/// Go `literalValueToJSON`.
pub(crate) fn literal_value_to_json(value: Option<LiteralValue>) -> Value {
    match value {
        Some(LiteralValue::String(s)) => Value::String(js_string_for_json(s).into_owned()),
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

/// The starts of Go's `ErrInvalidRequest`s that a handler returns after its params decoded.
///
/// Dispatch reports them as is, not as unmarshal errors of the params struct.
pub(crate) const INVALID_NUMBER_LITERAL_VALUE: &str = "invalid number literal value ";
pub(crate) const EXPECTED_PARAMETER_DECLARATION: &str = "expected a parameter declaration";
pub(crate) const EXPECTED_ASSIGNMENT_PATTERN: &str =
    "expected an object or array assignment pattern in an assignment or for-of initializer";
pub(crate) const EXPECTED_PARAMETER_PROPERTY: &str =
    "expected a parameter property with an identifier name";
pub(crate) const EXPECTED_PROPERTY_ACCESS: &str =
    "expected a property access, qualified name, or import type";

pub(crate) fn is_handler_invalid_request(message: &str) -> bool {
    [
        INVALID_NUMBER_LITERAL_VALUE,
        EXPECTED_PARAMETER_DECLARATION,
        EXPECTED_ASSIGNMENT_PATTERN,
        EXPECTED_PARAMETER_PROPERTY,
        EXPECTED_PROPERTY_ACCESS,
    ]
    .iter()
    .any(|start| message.starts_with(start))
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
                "{INVALID_NUMBER_LITERAL_VALUE}{}",
                quote(v.as_bytes(), QuoteStyle::Go)
            ))),
        },
        _ => Err(CheckerError::invalid(format!(
            "{INVALID_NUMBER_LITERAL_VALUE}{}",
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
            Value::Number(n) => f.write_str(&format_float_g(*n)),
            Value::Integer(n) => f.write_str(&format_float_g(*n as f64)),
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
