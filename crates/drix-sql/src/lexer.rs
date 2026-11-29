//! Hand-written SQL tokenizer.

use drix_core::{err, Result};

#[derive(Debug, Clone, PartialEq)]
pub enum Tok {
    /// Unquoted identifier or keyword, lowercased.
    Word(String),
    /// "Quoted" identifier, case preserved.
    QuotedIdent(String),
    Str(String),
    Number(String),
    Param(usize),
    LParen,
    RParen,
    Comma,
    Semicolon,
    Dot,
    Star,
    Plus,
    Minus,
    Slash,
    Percent,
    Eq,
    NotEq,
    Lt,
    LtEq,
    Gt,
    GtEq,
    Concat,
    Arrow,
    LongArrow,
    DoubleColon,
    Eof,
}

impl Tok {
    pub fn describe(&self) -> String {
        match self {
            Tok::Word(w) => format!("'{w}'"),
            Tok::QuotedIdent(w) => format!("\"{w}\""),
            Tok::Str(s) => format!("string '{s}'"),
            Tok::Number(n) => format!("number {n}"),
            Tok::Param(p) => format!("${p}"),
            Tok::Eof => "end of input".into(),
            other => format!("'{}'", other.symbol()),
        }
    }

    fn symbol(&self) -> &'static str {
        match self {
            Tok::LParen => "(",
            Tok::RParen => ")",
            Tok::Comma => ",",
            Tok::Semicolon => ";",
            Tok::Dot => ".",
            Tok::Star => "*",
            Tok::Plus => "+",
            Tok::Minus => "-",
            Tok::Slash => "/",
            Tok::Percent => "%",
            Tok::Eq => "=",
            Tok::NotEq => "<>",
            Tok::Lt => "<",
            Tok::LtEq => "<=",
            Tok::Gt => ">",
            Tok::GtEq => ">=",
            Tok::Concat => "||",
            Tok::Arrow => "->",
            Tok::LongArrow => "->>",
            Tok::DoubleColon => "::",
            _ => "?",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Token {
    pub tok: Tok,
    /// Byte offset in the source.
    pub pos: usize,
}

/// Words that cannot be used as bare identifiers / aliases.
pub fn is_reserved(w: &str) -> bool {
    matches!(
        w,
        "select" | "from" | "where" | "group" | "order" | "by" | "having" | "limit" | "offset" | "and" | "or"
            | "not" | "null" | "true" | "false" | "insert" | "into" | "values" | "update" | "set" | "delete"
            | "create" | "drop" | "table" | "join" | "left" | "right" | "inner" | "outer" | "cross" | "on"
            | "as" | "is" | "in" | "between" | "like" | "ilike" | "case" | "when" | "then" | "else" | "end"
            | "distinct" | "union" | "returning" | "exists" | "primary" | "references" | "default" | "asc"
            | "desc" | "with" | "using" | "check" | "unique" | "all" | "cast" | "full" | "natural"
    )
}

pub fn tokenize(src: &str) -> Result<Vec<Token>> {
    let bytes = src.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        let start = i;
        match c {
            b' ' | b'\t' | b'\n' | b'\r' => {
                i += 1;
                continue;
            }
            b'-' if bytes.get(i + 1) == Some(&b'-') => {
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
                continue;
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                i += 2;
                while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                    i += 1;
                }
                if i + 1 >= bytes.len() {
                    return Err(syntax(src, start, "unterminated /* comment"));
                }
                i += 2;
                continue;
            }
            b'\'' => {
                let mut s = String::new();
                i += 1;
                loop {
                    if i >= bytes.len() {
                        return Err(syntax(src, start, "unterminated string literal"));
                    }
                    if bytes[i] == b'\'' {
                        if bytes.get(i + 1) == Some(&b'\'') {
                            s.push('\'');
                            i += 2;
                            continue;
                        }
                        i += 1;
                        break;
                    }
                    let ch = src[i..].chars().next().unwrap();
                    s.push(ch);
                    i += ch.len_utf8();
                }
                out.push(Token { tok: Tok::Str(s), pos: start });
                continue;
            }
            b'"' => {
                let mut s = String::new();
                i += 1;
                loop {
                    if i >= bytes.len() {
                        return Err(syntax(src, start, "unterminated quoted identifier"));
                    }
                    if bytes[i] == b'"' {
                        if bytes.get(i + 1) == Some(&b'"') {
                            s.push('"');
                            i += 2;
                            continue;
                        }
                        i += 1;
                        break;
                    }
                    let ch = src[i..].chars().next().unwrap();
                    s.push(ch);
                    i += ch.len_utf8();
                }
                out.push(Token { tok: Tok::QuotedIdent(s), pos: start });
                continue;
            }
            b'$' => {
                // $1 parameter, or $$ / $tag$ dollar-quoted string
                if bytes.get(i + 1).is_some_and(|b| b.is_ascii_digit()) {
                    i += 1;
                    let ds = i;
                    while i < bytes.len() && bytes[i].is_ascii_digit() {
                        i += 1;
                    }
                    let n: usize = src[ds..i].parse().map_err(|_| syntax(src, start, "bad parameter"))?;
                    out.push(Token { tok: Tok::Param(n), pos: start });
                    continue;
                }
                let mut j = i + 1;
                while j < bytes.len() && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_') {
                    j += 1;
                }
                if bytes.get(j) != Some(&b'$') {
                    return Err(syntax(src, start, "unexpected '$'"));
                }
                let tag = &src[i..=j];
                let body_start = j + 1;
                match src[body_start..].find(tag) {
                    Some(rel) => {
                        out.push(Token { tok: Tok::Str(src[body_start..body_start + rel].to_string()), pos: start });
                        i = body_start + rel + tag.len();
                    }
                    None => return Err(syntax(src, start, "unterminated dollar-quoted string")),
                }
                continue;
            }
            b'0'..=b'9' => {
                while i < bytes.len() && bytes[i].is_ascii_digit() {
                    i += 1;
                }
                if i < bytes.len() && bytes[i] == b'.' && bytes.get(i + 1).is_some_and(|b| b.is_ascii_digit()) {
                    i += 1;
                    while i < bytes.len() && bytes[i].is_ascii_digit() {
                        i += 1;
                    }
                }
                if i < bytes.len() && (bytes[i] == b'e' || bytes[i] == b'E') {
                    let mut j = i + 1;
                    if j < bytes.len() && (bytes[j] == b'+' || bytes[j] == b'-') {
                        j += 1;
                    }
                    if j < bytes.len() && bytes[j].is_ascii_digit() {
                        i = j;
                        while i < bytes.len() && bytes[i].is_ascii_digit() {
                            i += 1;
                        }
                    }
                }
                out.push(Token { tok: Tok::Number(src[start..i].to_string()), pos: start });
                continue;
            }
            b'.' if bytes.get(i + 1).is_some_and(|b| b.is_ascii_digit()) => {
                i += 1;
                while i < bytes.len() && bytes[i].is_ascii_digit() {
                    i += 1;
                }
                out.push(Token { tok: Tok::Number(format!("0{}", &src[start..i])), pos: start });
                continue;
            }
            c if c.is_ascii_alphabetic() || c == b'_' || c >= 0x80 => {
                while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] >= 0x80) {
                    i += 1;
                }
                out.push(Token { tok: Tok::Word(src[start..i].to_lowercase()), pos: start });
                continue;
            }
            _ => {}
        }
        let two = bytes.get(i + 1).copied();
        let three = bytes.get(i + 2).copied();
        let (tok, len) = match (c, two, three) {
            (b'-', Some(b'>'), Some(b'>')) => (Tok::LongArrow, 3),
            (b'-', Some(b'>'), _) => (Tok::Arrow, 2),
            (b'<', Some(b'='), _) => (Tok::LtEq, 2),
            (b'>', Some(b'='), _) => (Tok::GtEq, 2),
            (b'<', Some(b'>'), _) => (Tok::NotEq, 2),
            (b'!', Some(b'='), _) => (Tok::NotEq, 2),
            (b'|', Some(b'|'), _) => (Tok::Concat, 2),
            (b':', Some(b':'), _) => (Tok::DoubleColon, 2),
            (b'=', Some(b'='), _) => (Tok::Eq, 2),
            (b'(', _, _) => (Tok::LParen, 1),
            (b')', _, _) => (Tok::RParen, 1),
            (b',', _, _) => (Tok::Comma, 1),
            (b';', _, _) => (Tok::Semicolon, 1),
            (b'.', _, _) => (Tok::Dot, 1),
            (b'*', _, _) => (Tok::Star, 1),
            (b'+', _, _) => (Tok::Plus, 1),
            (b'-', _, _) => (Tok::Minus, 1),
            (b'/', _, _) => (Tok::Slash, 1),
            (b'%', _, _) => (Tok::Percent, 1),
            (b'=', _, _) => (Tok::Eq, 1),
            (b'<', _, _) => (Tok::Lt, 1),
            (b'>', _, _) => (Tok::Gt, 1),
            _ => {
                let ch = src[i..].chars().next().unwrap();
                return Err(syntax(src, start, &format!("unexpected character '{ch}'")));
            }
        };
        out.push(Token { tok, pos: start });
        i += len;
    }
    out.push(Token { tok: Tok::Eof, pos: src.len() });
    Ok(out)
}

/// (line, column), both 1-based.
pub fn line_col(src: &str, pos: usize) -> (usize, usize) {
    let before = &src[..pos.min(src.len())];
    let line = before.matches('\n').count() + 1;
    let col = before.rfind('\n').map(|n| before.len() - n).unwrap_or(before.len() + 1);
    (line, col)
}

pub fn syntax(src: &str, pos: usize, msg: &str) -> drix_core::DrixError {
    let (line, col) = line_col(src, pos);
    err!(Syntax, "syntax error at line {line}, column {col}: {msg}")
}
