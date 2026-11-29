use crate::{err, DataType, Result};
use chrono::{DateTime, NaiveDate, NaiveDateTime, SecondsFormat, TimeZone, Utc};
use rust_decimal::prelude::{FromPrimitive, ToPrimitive};
use rust_decimal::Decimal;
use std::cmp::Ordering;
use std::fmt;
use std::str::FromStr;

/// A single SQL value. Timestamps are microseconds since the Unix epoch (UTC),
/// dates are days since the Unix epoch.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Decimal(Decimal),
    Text(String),
    Timestamp(i64),
    Date(i32),
    Uuid(uuid::Uuid),
    Json(serde_json::Value),
    Bytes(Vec<u8>),
}

pub type Row = Vec<Value>;

const EPOCH_DATE: NaiveDate = match NaiveDate::from_ymd_opt(1970, 1, 1) {
    Some(d) => d,
    None => panic!(),
};

impl Value {
    pub fn is_null(&self) -> bool {
        matches!(self, Value::Null)
    }

    pub fn data_type(&self) -> Option<DataType> {
        Some(match self {
            Value::Null => return None,
            Value::Bool(_) => DataType::Bool,
            Value::Int(_) => DataType::BigInt,
            Value::Float(_) => DataType::Float,
            Value::Decimal(_) => DataType::Decimal,
            Value::Text(_) => DataType::Text,
            Value::Timestamp(_) => DataType::Timestamp,
            Value::Date(_) => DataType::Date,
            Value::Uuid(_) => DataType::Uuid,
            Value::Json(_) => DataType::Json,
            Value::Bytes(_) => DataType::Bytes,
        })
    }

    pub fn now() -> Value {
        Value::Timestamp(Utc::now().timestamp_micros())
    }

    /// SQL truthiness: NULL is "unknown" and treated as false by WHERE.
    pub fn truthy(&self) -> bool {
        matches!(self, Value::Bool(true))
    }

    pub fn as_bool(&self) -> Result<Option<bool>> {
        match self {
            Value::Null => Ok(None),
            Value::Bool(b) => Ok(Some(*b)),
            other => Err(err!(Type, "expected BOOL, got {}", other.type_label())),
        }
    }

    pub fn as_i64(&self) -> Result<Option<i64>> {
        match self {
            Value::Null => Ok(None),
            Value::Int(i) => Ok(Some(*i)),
            Value::Float(f) => Ok(Some(f.round() as i64)),
            Value::Decimal(d) => Ok(d.round().to_i64()),
            Value::Text(s) => s
                .trim()
                .parse::<i64>()
                .map(Some)
                .map_err(|_| err!(Type, "invalid integer: '{s}'")),
            other => Err(err!(Type, "expected integer, got {}", other.type_label())),
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Value::Int(i) => Some(*i as f64),
            Value::Float(f) => Some(*f),
            Value::Decimal(d) => d.to_f64(),
            Value::Text(s) => s.trim().parse().ok(),
            _ => None,
        }
    }

    pub fn type_label(&self) -> &'static str {
        match self.data_type() {
            None => "NULL",
            Some(t) => t.sql_name(),
        }
    }

    /// Text representation used by `::text`, `||`, CSV export and the CLI.
    pub fn to_text(&self) -> String {
        match self {
            Value::Null => String::new(),
            Value::Bool(b) => if *b { "true".into() } else { "false".into() },
            Value::Int(i) => i.to_string(),
            Value::Float(f) => format_float(*f),
            Value::Decimal(d) => d.normalize().to_string(),
            Value::Text(s) => s.clone(),
            Value::Timestamp(us) => format_timestamp(*us, false),
            Value::Date(d) => format_date(*d),
            Value::Uuid(u) => u.hyphenated().to_string(),
            Value::Json(j) => j.to_string(),
            Value::Bytes(b) => {
                let mut s = String::with_capacity(2 + b.len() * 2);
                s.push_str("\\x");
                for byte in b {
                    s.push_str(&format!("{byte:02x}"));
                }
                s
            }
        }
    }

    /// JSON representation for the HTTP API.
    pub fn to_json(&self) -> serde_json::Value {
        use serde_json::Value as J;
        match self {
            Value::Null => J::Null,
            Value::Bool(b) => J::Bool(*b),
            Value::Int(i) => J::from(*i),
            Value::Float(f) => serde_json::Number::from_f64(*f).map(J::Number).unwrap_or(J::Null),
            Value::Decimal(d) => J::String(d.normalize().to_string()),
            Value::Timestamp(us) => J::String(format_timestamp(*us, true)),
            Value::Json(j) => j.clone(),
            other => J::String(other.to_text()),
        }
    }

    /// Build a value from JSON for the given column type (used by the REST API).
    pub fn from_json(j: &serde_json::Value, ty: DataType) -> Result<Value> {
        use serde_json::Value as J;
        let v = match j {
            J::Null => Value::Null,
            J::Bool(b) => Value::Bool(*b),
            J::Number(n) => {
                if let Some(i) = n.as_i64() {
                    Value::Int(i)
                } else {
                    Value::Float(n.as_f64().unwrap_or(0.0))
                }
            }
            J::String(s) => Value::Text(s.clone()),
            other => {
                if ty == DataType::Json {
                    return Ok(Value::Json(other.clone()));
                }
                return Err(err!(Type, "cannot convert JSON {} to {}", other, ty));
            }
        };
        if ty == DataType::Json && !matches!(v, Value::Null) && !matches!(j, J::String(_)) {
            return Ok(Value::Json(j.clone()));
        }
        v.cast_to(ty)
    }

    /// Convert to the given type (explicit CAST and implicit assignment coercion).
    pub fn cast_to(&self, ty: DataType) -> Result<Value> {
        use DataType as T;
        if self.is_null() {
            return Ok(Value::Null);
        }
        let out = match (self, ty) {
            (Value::Bool(b), T::Bool) => Value::Bool(*b),
            (Value::Bool(b), T::Int | T::BigInt) => Value::Int(*b as i64),
            (Value::Int(i), T::Bool) => Value::Bool(*i != 0),
            (Value::Int(i), T::Int) => {
                if *i < i32::MIN as i64 || *i > i32::MAX as i64 {
                    return Err(err!(Type, "value {i} is out of range for type INT"));
                }
                Value::Int(*i)
            }
            (Value::Int(i), T::BigInt) => Value::Int(*i),
            (Value::Int(i), T::Float) => Value::Float(*i as f64),
            (Value::Int(i), T::Decimal) => Value::Decimal(Decimal::from(*i)),
            (Value::Float(f), T::Float) => Value::Float(*f),
            (Value::Float(f), T::Int | T::BigInt) => {
                if !f.is_finite() {
                    return Err(err!(Type, "cannot convert {f} to integer"));
                }
                Value::Int(f.round() as i64).cast_to(ty)?
            }
            (Value::Float(f), T::Decimal) => Value::Decimal(
                Decimal::from_f64(*f).ok_or_else(|| err!(Type, "cannot convert {f} to DECIMAL"))?,
            ),
            (Value::Decimal(d), T::Decimal) => Value::Decimal(*d),
            (Value::Decimal(d), T::Float) => Value::Float(d.to_f64().unwrap_or(f64::NAN)),
            (Value::Decimal(d), T::Int | T::BigInt) => Value::Int(
                d.round().to_i64().ok_or_else(|| err!(Type, "DECIMAL {d} is out of range"))?,
            )
            .cast_to(ty)?,
            (Value::Timestamp(t), T::Timestamp) => Value::Timestamp(*t),
            (Value::Timestamp(t), T::Date) => Value::Date(t.div_euclid(86_400_000_000) as i32),
            (Value::Date(d), T::Date) => Value::Date(*d),
            (Value::Date(d), T::Timestamp) => Value::Timestamp(*d as i64 * 86_400_000_000),
            (Value::Uuid(u), T::Uuid) => Value::Uuid(*u),
            (Value::Json(j), T::Json) => Value::Json(j.clone()),
            (Value::Bytes(b), T::Bytes) => Value::Bytes(b.clone()),
            (Value::Json(serde_json::Value::String(s)), T::Text) => Value::Text(s.clone()),
            (v, T::Text) => Value::Text(v.to_text()),
            (Value::Text(s), t) => parse_text(s, t)?,
            (Value::Json(j), t) => match j {
                serde_json::Value::String(s) => parse_text(s, t)?,
                other => parse_text(&other.to_string(), t)?,
            },
            (v, t) => return Err(err!(Type, "cannot cast {} to {}", v.type_label(), t)),
        };
        Ok(out)
    }

    /// SQL comparison. Returns None when either side is NULL.
    pub fn sql_cmp(&self, other: &Value) -> Result<Option<Ordering>> {
        if self.is_null() || other.is_null() {
            return Ok(None);
        }
        Ok(Some(compare_non_null(self, other)?))
    }

    /// Total order for ORDER BY / grouping: NULLs sort last, incomparable types by type rank.
    pub fn total_cmp(&self, other: &Value) -> Ordering {
        match (self.is_null(), other.is_null()) {
            (true, true) => Ordering::Equal,
            (true, false) => Ordering::Greater,
            (false, true) => Ordering::Less,
            _ => compare_non_null(self, other).unwrap_or_else(|_| type_rank(self).cmp(&type_rank(other))),
        }
    }
}

fn type_rank(v: &Value) -> u8 {
    match v {
        Value::Null => 255,
        Value::Bool(_) => 1,
        Value::Int(_) | Value::Float(_) | Value::Decimal(_) => 2,
        Value::Text(_) => 3,
        Value::Timestamp(_) => 4,
        Value::Date(_) => 5,
        Value::Uuid(_) => 6,
        Value::Json(_) => 7,
        Value::Bytes(_) => 8,
    }
}

fn compare_non_null(a: &Value, b: &Value) -> Result<Ordering> {
    use Value::*;
    Ok(match (a, b) {
        (Bool(x), Bool(y)) => x.cmp(y),
        (Int(x), Int(y)) => x.cmp(y),
        (Decimal(x), Decimal(y)) => x.cmp(y),
        (Int(x), Decimal(y)) => rust_decimal::Decimal::from(*x).cmp(y),
        (Decimal(x), Int(y)) => x.cmp(&rust_decimal::Decimal::from(*y)),
        (Int(_) | Float(_) | Decimal(_), Int(_) | Float(_) | Decimal(_)) => {
            let x = a.as_f64().unwrap_or(f64::NAN);
            let y = b.as_f64().unwrap_or(f64::NAN);
            x.partial_cmp(&y).unwrap_or_else(|| x.total_cmp(&y))
        }
        (Text(x), Text(y)) => x.cmp(y),
        (Timestamp(x), Timestamp(y)) => x.cmp(y),
        (Date(x), Date(y)) => x.cmp(y),
        (Timestamp(x), Date(y)) => x.cmp(&(*y as i64 * 86_400_000_000)),
        (Date(x), Timestamp(y)) => (*x as i64 * 86_400_000_000).cmp(y),
        (Uuid(x), Uuid(y)) => x.cmp(y),
        (Bytes(x), Bytes(y)) => x.cmp(y),
        (Json(x), Json(y)) => x.to_string().cmp(&y.to_string()),
        // Text literal compared with a typed value: coerce the text side.
        (Text(s), other) => {
            let t = other.data_type().unwrap();
            let coerced = parse_text(s, t)?;
            compare_non_null(&coerced, other)?
        }
        (other, Text(s)) => {
            let t = other.data_type().unwrap();
            let coerced = parse_text(s, t)?;
            compare_non_null(other, &coerced)?
        }
        (x, y) => {
            return Err(err!(Type, "cannot compare {} with {}", x.type_label(), y.type_label()))
        }
    })
}

pub fn parse_text(s: &str, ty: DataType) -> Result<Value> {
    use DataType as T;
    let t = s.trim();
    Ok(match ty {
        T::Text => Value::Text(s.to_string()),
        T::Bool => match t.to_ascii_lowercase().as_str() {
            "true" | "t" | "yes" | "y" | "on" | "1" => Value::Bool(true),
            "false" | "f" | "no" | "n" | "off" | "0" => Value::Bool(false),
            _ => return Err(err!(Type, "invalid BOOL: '{s}'")),
        },
        T::Int | T::BigInt => {
            let i = t.parse::<i64>().map_err(|_| err!(Type, "invalid integer: '{s}'"))?;
            Value::Int(i).cast_to(ty)?
        }
        T::Float => Value::Float(t.parse::<f64>().map_err(|_| err!(Type, "invalid FLOAT: '{s}'"))?),
        T::Decimal => Value::Decimal(
            Decimal::from_str(t)
                .or_else(|_| Decimal::from_scientific(t))
                .map_err(|_| err!(Type, "invalid DECIMAL: '{s}'"))?,
        ),
        T::Timestamp => Value::Timestamp(parse_timestamp(t)?),
        T::Date => Value::Date(parse_date(t)?),
        T::Uuid => Value::Uuid(uuid::Uuid::parse_str(t).map_err(|_| err!(Type, "invalid UUID: '{s}'"))?),
        T::Json => Value::Json(serde_json::from_str(s).map_err(|e| err!(Type, "invalid JSON: {e}"))?),
        T::Bytes => {
            if let Some(hex) = t.strip_prefix("\\x") {
                if hex.len() % 2 != 0 {
                    return Err(err!(Type, "invalid hex bytes"));
                }
                let mut out = Vec::with_capacity(hex.len() / 2);
                for i in (0..hex.len()).step_by(2) {
                    out.push(
                        u8::from_str_radix(&hex[i..i + 2], 16).map_err(|_| err!(Type, "invalid hex bytes"))?,
                    );
                }
                Value::Bytes(out)
            } else {
                Value::Bytes(s.as_bytes().to_vec())
            }
        }
    })
}

pub fn parse_timestamp(s: &str) -> Result<i64> {
    if let Ok(dt) = DateTime::parse_from_rfc3339(s) {
        return Ok(dt.with_timezone(&Utc).timestamp_micros());
    }
    let normalized = s.replace('T', " ");
    let n = normalized.trim_end_matches('Z').trim_end_matches("+00").trim_end_matches("+00:00");
    for fmt in ["%Y-%m-%d %H:%M:%S%.f", "%Y-%m-%d %H:%M:%S", "%Y-%m-%d %H:%M"] {
        if let Ok(ndt) = NaiveDateTime::parse_from_str(n, fmt) {
            return Ok(Utc.from_utc_datetime(&ndt).timestamp_micros());
        }
    }
    for fmt in ["%Y-%m-%d %H:%M:%S%.f%#z", "%Y-%m-%d %H:%M:%S%#z"] {
        if let Ok(dt) = DateTime::parse_from_str(&normalized, fmt) {
            return Ok(dt.with_timezone(&Utc).timestamp_micros());
        }
    }
    if let Ok(d) = NaiveDate::parse_from_str(n, "%Y-%m-%d") {
        return Ok(d.signed_duration_since(EPOCH_DATE).num_days() * 86_400_000_000);
    }
    Err(err!(Type, "invalid TIMESTAMP: '{s}'"))
}

pub fn parse_date(s: &str) -> Result<i32> {
    if let Ok(d) = NaiveDate::parse_from_str(s, "%Y-%m-%d") {
        return Ok(d.signed_duration_since(EPOCH_DATE).num_days() as i32);
    }
    let ts = parse_timestamp(s).map_err(|_| err!(Type, "invalid DATE: '{s}'"))?;
    Ok(ts.div_euclid(86_400_000_000) as i32)
}

pub fn format_timestamp(us: i64, iso: bool) -> String {
    match Utc.timestamp_micros(us).single() {
        Some(dt) => {
            if iso {
                dt.to_rfc3339_opts(SecondsFormat::AutoSi, true)
            } else if us % 1_000_000 == 0 {
                dt.format("%Y-%m-%d %H:%M:%S").to_string()
            } else {
                dt.format("%Y-%m-%d %H:%M:%S%.6f").to_string()
            }
        }
        None => format!("<invalid timestamp {us}>"),
    }
}

pub fn format_date(days: i32) -> String {
    match EPOCH_DATE.checked_add_signed(chrono::Duration::days(days as i64)) {
        Some(d) => d.format("%Y-%m-%d").to_string(),
        None => format!("<invalid date {days}>"),
    }
}

pub fn timestamp_to_datetime(us: i64) -> Option<DateTime<Utc>> {
    Utc.timestamp_micros(us).single()
}

fn format_float(f: f64) -> String {
    if f.is_finite() && f.fract() == 0.0 && f.abs() < 1e16 {
        format!("{}", f as i64)
    } else {
        format!("{f}")
    }
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Value::Null => f.write_str("NULL"),
            other => f.write_str(&other.to_text()),
        }
    }
}
