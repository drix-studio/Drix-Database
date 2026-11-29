use serde::{Deserialize, Serialize};
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DataType {
    Bool,
    Int,
    BigInt,
    Float,
    Decimal,
    Text,
    Timestamp,
    Date,
    Uuid,
    Json,
    Bytes,
}

impl DataType {
    /// Parse a SQL type name (already lowercased, without modifiers).
    pub fn from_sql_name(name: &str) -> Option<(DataType, bool)> {
        // returns (type, is_serial)
        let t = match name {
            "bool" | "boolean" => DataType::Bool,
            "int" | "integer" | "int4" | "smallint" | "int2" => DataType::Int,
            "bigint" | "int8" => DataType::BigInt,
            "serial" | "serial4" => return Some((DataType::Int, true)),
            "bigserial" | "serial8" => return Some((DataType::BigInt, true)),
            "float" | "float8" | "float4" | "real" | "double" | "double precision" => DataType::Float,
            "decimal" | "numeric" => DataType::Decimal,
            "text" | "varchar" | "char" | "character" | "string" | "character varying" => DataType::Text,
            "timestamp" | "timestamptz" | "datetime" => DataType::Timestamp,
            "date" => DataType::Date,
            "uuid" => DataType::Uuid,
            "json" | "jsonb" => DataType::Json,
            "bytes" | "bytea" | "blob" => DataType::Bytes,
            _ => return None,
        };
        Some((t, false))
    }

    pub fn sql_name(self) -> &'static str {
        match self {
            DataType::Bool => "BOOL",
            DataType::Int => "INT",
            DataType::BigInt => "BIGINT",
            DataType::Float => "FLOAT",
            DataType::Decimal => "DECIMAL",
            DataType::Text => "TEXT",
            DataType::Timestamp => "TIMESTAMP",
            DataType::Date => "DATE",
            DataType::Uuid => "UUID",
            DataType::Json => "JSON",
            DataType::Bytes => "BYTES",
        }
    }

    pub fn is_numeric(self) -> bool {
        matches!(self, DataType::Int | DataType::BigInt | DataType::Float | DataType::Decimal)
    }
}

impl fmt::Display for DataType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.sql_name())
    }
}
