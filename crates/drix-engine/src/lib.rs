//! DrixDB query engine: catalog, planner, executor, constraints, functions,
//! row-level security and transactions on top of `drix-storage`.

pub mod auth;
pub mod catalog;
pub mod context;
mod ddl;
mod dml;
mod engine;
mod eval;
pub mod exec;
pub mod plan;
pub mod planner;
pub mod result;

pub use context::Identity;
pub use engine::{Bootstrap, ChangeListener, Engine, EngineOptions, EngineStats, Session};
pub use exec::ExplainNode;
pub use result::{ChangeEvent, ColumnInfo, QueryResult, StatementOutcome};
