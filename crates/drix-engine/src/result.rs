use crate::exec::ExplainNode;
use drix_core::{DataType, DrixError, Row};
use serde::Serialize;
use std::time::Duration;

#[derive(Debug, Clone, Serialize)]
pub struct ColumnInfo {
    pub name: String,
    #[serde(rename = "type")]
    pub ty: Option<DataType>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub table: Option<String>,
}

#[derive(Debug, Clone)]
pub enum QueryResult {
    Rows { columns: Vec<ColumnInfo>, rows: Vec<Row> },
    Command { tag: String, rows_affected: u64, message: Option<String> },
    Explain { plan: ExplainNode, text: String },
}

impl QueryResult {
    pub fn ok(tag: &str) -> QueryResult {
        QueryResult::Command { tag: tag.into(), rows_affected: 0, message: None }
    }

    pub fn with_message(tag: &str, msg: impl Into<String>) -> QueryResult {
        QueryResult::Command { tag: tag.into(), rows_affected: 0, message: Some(msg.into()) }
    }

    pub fn rows(&self) -> &[Row] {
        match self {
            QueryResult::Rows { rows, .. } => rows,
            _ => &[],
        }
    }
}

/// A committed data change, delivered to realtime subscribers.
#[derive(Debug, Clone)]
pub struct ChangeEvent {
    pub table: String,
    /// INSERT | UPDATE | DELETE
    pub op: String,
    pub columns: std::sync::Arc<Vec<String>>,
    pub new: Option<Row>,
    pub old: Option<Row>,
    pub ts: i64,
}

#[derive(Debug, Clone)]
pub struct StatementOutcome {
    pub sql: String,
    pub result: Result<QueryResult, DrixError>,
    pub elapsed: Duration,
    pub rows_scanned: u64,
}
