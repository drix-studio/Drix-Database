//! Core types shared by every DrixDB crate: values, data types, errors and encodings.

pub mod encoding;
mod error;
mod types;
mod value;

pub use error::{DrixError, ErrorKind, Result};
pub use types::DataType;
pub use value::{
    format_date, format_timestamp, parse_date, parse_text, parse_timestamp, timestamp_to_datetime, Row,
    Value,
};
pub use rust_decimal::{Decimal, RoundingStrategy};
