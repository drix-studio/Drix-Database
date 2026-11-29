use std::fmt;

/// Broad error classes. Each maps to a stable code that clients (Studio, CLI, REST)
/// can rely on, similar in spirit to SQLSTATE.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    Syntax,
    Semantic,
    Type,
    Constraint,
    Permission,
    NotFound,
    AlreadyExists,
    Transaction,
    Io,
    Corrupt,
    Auth,
    Internal,
}

impl ErrorKind {
    pub fn code(self) -> &'static str {
        match self {
            ErrorKind::Syntax => "syntax_error",
            ErrorKind::Semantic => "semantic_error",
            ErrorKind::Type => "type_error",
            ErrorKind::Constraint => "constraint_violation",
            ErrorKind::Permission => "permission_denied",
            ErrorKind::NotFound => "not_found",
            ErrorKind::AlreadyExists => "already_exists",
            ErrorKind::Transaction => "transaction_error",
            ErrorKind::Io => "io_error",
            ErrorKind::Corrupt => "data_corrupted",
            ErrorKind::Auth => "auth_error",
            ErrorKind::Internal => "internal_error",
        }
    }
}

#[derive(Debug, Clone)]
pub struct DrixError {
    pub kind: ErrorKind,
    pub message: String,
}

impl DrixError {
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        DrixError { kind, message: message.into() }
    }
}

impl fmt::Display for DrixError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for DrixError {}

impl From<std::io::Error> for DrixError {
    fn from(e: std::io::Error) -> Self {
        DrixError::new(ErrorKind::Io, format!("I/O error: {e}"))
    }
}

pub type Result<T> = std::result::Result<T, DrixError>;

/// Shorthand constructors: `err!(Semantic, "table {} not found", name)`.
#[macro_export]
macro_rules! err {
    ($kind:ident, $($arg:tt)*) => {
        $crate::DrixError::new($crate::ErrorKind::$kind, format!($($arg)*))
    };
}

#[macro_export]
macro_rules! bail {
    ($kind:ident, $($arg:tt)*) => {
        return Err($crate::err!($kind, $($arg)*))
    };
}
