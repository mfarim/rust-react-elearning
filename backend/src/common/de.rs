//! Lenient deserializers for form values: numbers sent as strings ("3"),
//! booleans sent as strings ("true"), and empty strings as null.

use serde::Deserialize;
use serde::de::{self, Deserializer};
use serde_json::Value;

fn number_from(value: Value) -> Result<Option<f64>, String> {
    match value {
        Value::Null => Ok(None),
        Value::Number(n) => Ok(n.as_f64()),
        Value::String(s) if s.trim().is_empty() => Ok(None),
        Value::String(s) => s
            .trim()
            .parse::<f64>()
            .map(Some)
            .map_err(|_| format!("not a number: {s}")),
        Value::Bool(b) => Ok(Some(if b { 1.0 } else { 0.0 })),
        other => Err(format!("not a number: {other}")),
    }
}

pub fn opt_i64<'de, D: Deserializer<'de>>(d: D) -> Result<Option<i64>, D::Error> {
    let value = Value::deserialize(d)?;
    if let Value::Number(n) = &value
        && let Some(i) = n.as_i64()
    {
        return Ok(Some(i));
    }
    if let Value::String(s) = &value
        && let Ok(i) = s.trim().parse::<i64>()
    {
        return Ok(Some(i));
    }
    number_from(value)
        .map(|v| v.map(|f| f as i64))
        .map_err(de::Error::custom)
}

pub fn opt_i32<'de, D: Deserializer<'de>>(d: D) -> Result<Option<i32>, D::Error> {
    opt_i64(d).map(|v| v.map(|i| i as i32))
}

pub fn opt_bool<'de, D: Deserializer<'de>>(d: D) -> Result<Option<bool>, D::Error> {
    match Value::deserialize(d)? {
        Value::Null => Ok(None),
        Value::Bool(b) => Ok(Some(b)),
        Value::String(s) if s.trim().is_empty() => Ok(None),
        Value::String(s) => match s.trim().to_ascii_lowercase().as_str() {
            "true" => Ok(Some(true)),
            "false" => Ok(Some(false)),
            _ => Err(de::Error::custom(format!("not a boolean: {s}"))),
        },
        Value::Number(n) => Ok(Some(n.as_i64().unwrap_or(0) != 0)),
        other => Err(de::Error::custom(format!("not a boolean: {other}"))),
    }
}

/// A string field that also accepts numbers (`123` becomes `"123"`).
pub fn opt_string<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    match Value::deserialize(d)? {
        Value::Null => Ok(None),
        Value::String(s) => Ok(Some(s)),
        Value::Number(n) => Ok(Some(n.to_string())),
        Value::Bool(b) => Ok(Some(b.to_string())),
        other => Err(de::Error::custom(format!("not a string: {other}"))),
    }
}
