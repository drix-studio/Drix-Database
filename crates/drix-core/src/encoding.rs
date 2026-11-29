//! Binary encodings.
//!
//! * Row encoding: compact, tagged, used for table values on disk.
//! * Key encoding: "memcomparable", so the byte order of an encoded key equals the SQL
//!   order of the values. This lets the B+tree compare keys with a plain `memcmp`.

use crate::{err, Result, Value};
use rust_decimal::prelude::ToPrimitive;
use rust_decimal::Decimal;

// ---------- varints ----------

pub fn put_uvarint(out: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        out.push((v as u8) | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

pub fn get_uvarint(buf: &[u8], pos: &mut usize) -> Result<u64> {
    let mut result = 0u64;
    let mut shift = 0;
    loop {
        let b = *buf.get(*pos).ok_or_else(|| err!(Corrupt, "truncated varint"))?;
        *pos += 1;
        result |= ((b & 0x7f) as u64) << shift;
        if b & 0x80 == 0 {
            return Ok(result);
        }
        shift += 7;
        if shift > 63 {
            return Err(err!(Corrupt, "varint overflow"));
        }
    }
}

fn zigzag(v: i64) -> u64 {
    ((v << 1) ^ (v >> 63)) as u64
}

fn unzigzag(v: u64) -> i64 {
    ((v >> 1) as i64) ^ -((v & 1) as i64)
}

// ---------- row encoding ----------

const T_NULL: u8 = 0;
const T_FALSE: u8 = 1;
const T_TRUE: u8 = 2;
const T_INT: u8 = 3;
const T_FLOAT: u8 = 4;
const T_DECIMAL: u8 = 5;
const T_TEXT: u8 = 6;
const T_TS: u8 = 7;
const T_DATE: u8 = 8;
const T_UUID: u8 = 9;
const T_JSON: u8 = 10;
const T_BYTES: u8 = 11;

pub fn encode_row(row: &[Value]) -> Vec<u8> {
    let mut out = Vec::with_capacity(16 + row.len() * 8);
    put_uvarint(&mut out, row.len() as u64);
    for v in row {
        match v {
            Value::Null => out.push(T_NULL),
            Value::Bool(false) => out.push(T_FALSE),
            Value::Bool(true) => out.push(T_TRUE),
            Value::Int(i) => {
                out.push(T_INT);
                put_uvarint(&mut out, zigzag(*i));
            }
            Value::Float(f) => {
                out.push(T_FLOAT);
                out.extend_from_slice(&f.to_le_bytes());
            }
            Value::Decimal(d) => {
                out.push(T_DECIMAL);
                out.extend_from_slice(&d.serialize());
            }
            Value::Text(s) => {
                out.push(T_TEXT);
                put_uvarint(&mut out, s.len() as u64);
                out.extend_from_slice(s.as_bytes());
            }
            Value::Timestamp(t) => {
                out.push(T_TS);
                out.extend_from_slice(&t.to_le_bytes());
            }
            Value::Date(d) => {
                out.push(T_DATE);
                out.extend_from_slice(&d.to_le_bytes());
            }
            Value::Uuid(u) => {
                out.push(T_UUID);
                out.extend_from_slice(u.as_bytes());
            }
            Value::Json(j) => {
                let s = j.to_string();
                out.push(T_JSON);
                put_uvarint(&mut out, s.len() as u64);
                out.extend_from_slice(s.as_bytes());
            }
            Value::Bytes(b) => {
                out.push(T_BYTES);
                put_uvarint(&mut out, b.len() as u64);
                out.extend_from_slice(b);
            }
        }
    }
    out
}

fn take<'a>(buf: &'a [u8], pos: &mut usize, n: usize) -> Result<&'a [u8]> {
    let end = pos.checked_add(n).ok_or_else(|| err!(Corrupt, "row overflow"))?;
    let s = buf.get(*pos..end).ok_or_else(|| err!(Corrupt, "truncated row"))?;
    *pos = end;
    Ok(s)
}

pub fn decode_row(buf: &[u8]) -> Result<Vec<Value>> {
    let mut pos = 0;
    let n = get_uvarint(buf, &mut pos)? as usize;
    let mut row = Vec::with_capacity(n);
    for _ in 0..n {
        let tag = *buf.get(pos).ok_or_else(|| err!(Corrupt, "truncated row"))?;
        pos += 1;
        let v = match tag {
            T_NULL => Value::Null,
            T_FALSE => Value::Bool(false),
            T_TRUE => Value::Bool(true),
            T_INT => Value::Int(unzigzag(get_uvarint(buf, &mut pos)?)),
            T_FLOAT => Value::Float(f64::from_le_bytes(take(buf, &mut pos, 8)?.try_into().unwrap())),
            T_DECIMAL => Value::Decimal(Decimal::deserialize(take(buf, &mut pos, 16)?.try_into().unwrap())),
            T_TEXT => {
                let len = get_uvarint(buf, &mut pos)? as usize;
                let b = take(buf, &mut pos, len)?;
                Value::Text(String::from_utf8(b.to_vec()).map_err(|_| err!(Corrupt, "invalid UTF-8"))?)
            }
            T_TS => Value::Timestamp(i64::from_le_bytes(take(buf, &mut pos, 8)?.try_into().unwrap())),
            T_DATE => Value::Date(i32::from_le_bytes(take(buf, &mut pos, 4)?.try_into().unwrap())),
            T_UUID => Value::Uuid(uuid::Uuid::from_bytes(take(buf, &mut pos, 16)?.try_into().unwrap())),
            T_JSON => {
                let len = get_uvarint(buf, &mut pos)? as usize;
                let b = take(buf, &mut pos, len)?;
                Value::Json(serde_json::from_slice(b).map_err(|_| err!(Corrupt, "invalid JSON in row"))?)
            }
            T_BYTES => {
                let len = get_uvarint(buf, &mut pos)? as usize;
                Value::Bytes(take(buf, &mut pos, len)?.to_vec())
            }
            t => return Err(err!(Corrupt, "unknown value tag {t}")),
        };
        row.push(v);
    }
    Ok(row)
}

// ---------- memcomparable key encoding ----------

const K_NULL: u8 = 0x00;
const K_BOOL: u8 = 0x10;
const K_INT: u8 = 0x20;
const K_FLOAT: u8 = 0x21;
const K_DECIMAL: u8 = 0x22;
const K_TEXT: u8 = 0x30;
const K_TS: u8 = 0x40;
const K_DATE: u8 = 0x41;
const K_UUID: u8 = 0x50;
const K_JSON: u8 = 0x60;
const K_BYTES: u8 = 0x70;

/// Byte that is greater than any encoded component start; used to build
/// exclusive upper bounds for prefix scans.
pub const KEY_MAX_BYTE: u8 = 0xFF;

fn encode_f64(out: &mut Vec<u8>, f: f64) {
    let f = if f == 0.0 { 0.0 } else { f }; // normalise -0.0
    let bits = f.to_bits();
    let bits = if bits >> 63 == 1 { !bits } else { bits ^ (1 << 63) };
    out.extend_from_slice(&bits.to_be_bytes());
}

fn encode_escaped(out: &mut Vec<u8>, b: &[u8]) {
    for &c in b {
        if c == 0 {
            out.push(0);
            out.push(0xFF);
        } else {
            out.push(c);
        }
    }
    out.push(0);
    out.push(0);
}

pub fn encode_key_value(out: &mut Vec<u8>, v: &Value) {
    match v {
        Value::Null => out.push(K_NULL),
        Value::Bool(b) => {
            out.push(K_BOOL);
            out.push(*b as u8);
        }
        Value::Int(i) => {
            out.push(K_INT);
            out.extend_from_slice(&((*i as u64) ^ (1 << 63)).to_be_bytes());
        }
        Value::Float(f) => {
            out.push(K_FLOAT);
            encode_f64(out, *f);
        }
        Value::Decimal(d) => {
            out.push(K_DECIMAL);
            encode_f64(out, d.to_f64().unwrap_or(0.0));
        }
        Value::Text(s) => {
            out.push(K_TEXT);
            encode_escaped(out, s.as_bytes());
        }
        Value::Timestamp(t) => {
            out.push(K_TS);
            out.extend_from_slice(&((*t as u64) ^ (1 << 63)).to_be_bytes());
        }
        Value::Date(d) => {
            out.push(K_DATE);
            out.extend_from_slice(&((*d as u32) ^ (1 << 31)).to_be_bytes());
        }
        Value::Uuid(u) => {
            out.push(K_UUID);
            out.extend_from_slice(u.as_bytes());
        }
        Value::Json(j) => {
            out.push(K_JSON);
            encode_escaped(out, j.to_string().as_bytes());
        }
        Value::Bytes(b) => {
            out.push(K_BYTES);
            encode_escaped(out, b);
        }
    }
}

pub fn encode_key(values: &[Value]) -> Vec<u8> {
    let mut out = Vec::with_capacity(values.len() * 10);
    for v in values {
        encode_key_value(&mut out, v);
    }
    out
}

pub fn encode_rowid(rowid: i64) -> [u8; 8] {
    ((rowid as u64) ^ (1 << 63)).to_be_bytes()
}

pub fn decode_rowid(b: &[u8]) -> Result<i64> {
    let arr: [u8; 8] = b.try_into().map_err(|_| err!(Corrupt, "bad rowid key"))?;
    Ok((u64::from_be_bytes(arr) ^ (1 << 63)) as i64)
}

/// Rowid stored as the final 8 bytes of a secondary index key.
pub fn rowid_from_index_key(key: &[u8]) -> Result<i64> {
    if key.len() < 8 {
        return Err(err!(Corrupt, "index key too short"));
    }
    decode_rowid(&key[key.len() - 8..])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn row_roundtrip() {
        let row = vec![
            Value::Null,
            Value::Bool(true),
            Value::Int(-42),
            Value::Float(3.5),
            Value::Decimal(Decimal::new(12345, 2)),
            Value::Text("hej ✓".into()),
            Value::Timestamp(1_700_000_000_000_000),
            Value::Date(19000),
            Value::Uuid(uuid::Uuid::new_v4()),
            Value::Json(serde_json::json!({"a": [1, 2]})),
            Value::Bytes(vec![0, 1, 255]),
        ];
        assert_eq!(decode_row(&encode_row(&row)).unwrap(), row);
    }

    #[test]
    fn key_order_matches_value_order() {
        let ints = [-1000i64, -1, 0, 1, 5, 1 << 40];
        for w in ints.windows(2) {
            assert!(encode_key(&[Value::Int(w[0])]) < encode_key(&[Value::Int(w[1])]));
        }
        let floats = [-10.5, -0.1, 0.0, 0.1, 2.0, 1e10];
        for w in floats.windows(2) {
            assert!(encode_key(&[Value::Float(w[0])]) < encode_key(&[Value::Float(w[1])]));
        }
        let texts = ["", "a", "a\0b", "ab", "b"];
        for w in texts.windows(2) {
            assert!(
                encode_key(&[Value::Text(w[0].into())]) < encode_key(&[Value::Text(w[1].into())]),
                "{:?} < {:?}",
                w[0],
                w[1]
            );
        }
        // composite: ("a", 2) < ("ab", 1)
        assert!(
            encode_key(&[Value::Text("a".into()), Value::Int(2)])
                < encode_key(&[Value::Text("ab".into()), Value::Int(1)])
        );
        assert_eq!(decode_rowid(&encode_rowid(-7)).unwrap(), -7);
    }
}
