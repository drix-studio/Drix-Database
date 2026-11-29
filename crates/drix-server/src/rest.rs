//! Auto-generated REST API for every table (PostgREST-style filters).
//!
//! GET    /v1/rest/{table}?select=a,b&age=gte.18&name=ilike.*an*&order=name.asc&limit=20&offset=0
//! POST   /v1/rest/{table}           body: object or array of objects
//! PATCH  /v1/rest/{table}?id=eq.1   body: object with the new values
//! DELETE /v1/rest/{table}?id=eq.1
//!
//! Everything is translated to SQL and runs with the caller's identity, so grants and
//! row-level security apply exactly as they do for SQL.

use crate::state::{status_for, ApiError, ApiResult, AppState, Auth, Db};
use axum::body::Bytes;
use axum::extract::{Path, RawQuery, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use drix_engine::{Identity, QueryResult, Session};
use drix_sql::ast::{quote_ident, quote_string};
use serde_json::{Map, Value as J};
use std::sync::Arc;

pub fn url_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < b.len() => {
                match u8::from_str_radix(std::str::from_utf8(&b[i + 1..i + 3]).unwrap_or("zz"), 16) {
                    Ok(v) => {
                        out.push(v);
                        i += 3;
                    }
                    Err(_) => {
                        out.push(b'%');
                        i += 1;
                    }
                }
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).to_string()
}

fn parse_query(raw: &Option<String>) -> Vec<(String, String)> {
    raw.as_deref()
        .unwrap_or("")
        .split('&')
        .filter(|p| !p.is_empty())
        .map(|p| match p.split_once('=') {
            Some((k, v)) => (url_decode(k), url_decode(v)),
            None => (url_decode(p), String::new()),
        })
        .collect()
}

const RESERVED: &[&str] = &["select", "order", "limit", "offset", "on_conflict", "token", "apikey", "all"];

struct TableInfo {
    columns: Vec<String>,
}

fn table_info(db: &Db, name: &str) -> ApiResult<TableInfo> {
    let cat = db.engine.catalog();
    let t = cat.tables.get(name).ok_or_else(|| ApiError::not_found(format!("table \"{name}\" does not exist")))?;
    Ok(TableInfo { columns: t.columns.iter().map(|c| c.name.clone()).collect() })
}

fn check_col(info: &TableInfo, c: &str) -> ApiResult<String> {
    if info.columns.iter().any(|x| x == c) {
        Ok(quote_ident(c))
    } else {
        Err(ApiError::bad_request(format!("unknown column \"{c}\"")))
    }
}

fn literal(v: &J) -> String {
    match v {
        J::Null => "NULL".into(),
        J::Bool(b) => if *b { "TRUE".into() } else { "FALSE".into() },
        J::Number(n) => n.to_string(),
        J::String(s) => quote_string(s),
        other => quote_string(&other.to_string()),
    }
}

/// Split `a,b,"c,d"` honoring double quotes.
fn split_list(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    for c in s.chars() {
        match c {
            '"' => quoted = !quoted,
            ',' if !quoted => out.push(std::mem::take(&mut cur)),
            c => cur.push(c),
        }
    }
    out.push(cur);
    out
}

fn filter_sql(info: &TableInfo, col: &str, spec: &str) -> ApiResult<String> {
    let c = check_col(info, col)?;
    let (negate, spec) = match spec.strip_prefix("not.") {
        Some(rest) => (true, rest),
        None => (false, spec),
    };
    let (op, val) = spec.split_once('.').ok_or_else(|| ApiError::bad_request(format!("invalid filter for \"{col}\": use op.value, e.g. eq.5")))?;
    let lit = || quote_string(val);
    let cond = match op {
        "eq" => format!("{c} = {}", lit()),
        "neq" => format!("{c} <> {}", lit()),
        "gt" => format!("{c} > {}", lit()),
        "gte" => format!("{c} >= {}", lit()),
        "lt" => format!("{c} < {}", lit()),
        "lte" => format!("{c} <= {}", lit()),
        "like" => format!("{c} LIKE {}", quote_string(&val.replace('*', "%"))),
        "ilike" => format!("{c} ILIKE {}", quote_string(&val.replace('*', "%"))),
        "is" => match val.to_ascii_lowercase().as_str() {
            "null" => format!("{c} IS NULL"),
            "true" => format!("{c} IS TRUE"),
            "false" => format!("{c} IS FALSE"),
            _ => return Err(ApiError::bad_request("is. accepts null, true or false")),
        },
        "in" => {
            let inner = val.trim_start_matches('(').trim_end_matches(')');
            let items: Vec<String> = split_list(inner).iter().map(|x| quote_string(x)).collect();
            if items.is_empty() {
                return Err(ApiError::bad_request("in. needs at least one value"));
            }
            format!("{c} IN ({})", items.join(", "))
        }
        other => return Err(ApiError::bad_request(format!("unknown filter operator \"{other}\""))),
    };
    Ok(if negate { format!("NOT ({cond})") } else { cond })
}

struct Parsed {
    select: String,
    filters: Vec<String>,
    order: Vec<String>,
    limit: Option<u64>,
    offset: Option<u64>,
    on_conflict: Option<Vec<String>>,
    all: bool,
}

fn parse(info: &TableInfo, raw: &Option<String>) -> ApiResult<Parsed> {
    let mut p = Parsed { select: "*".into(), filters: vec![], order: vec![], limit: None, offset: None, on_conflict: None, all: false };
    for (k, v) in parse_query(raw) {
        match k.as_str() {
            "select" => {
                let cols: Vec<String> = v
                    .split(',')
                    .map(|c| c.trim())
                    .filter(|c| !c.is_empty())
                    .map(|c| if c == "*" { Ok("*".to_string()) } else { check_col(info, c) })
                    .collect::<ApiResult<_>>()?;
                if !cols.is_empty() {
                    p.select = cols.join(", ");
                }
            }
            "order" => {
                for item in v.split(',') {
                    let mut parts = item.split('.');
                    let col = check_col(info, parts.next().unwrap_or(""))?;
                    let mut s = col;
                    for m in parts {
                        match m {
                            "asc" => s.push_str(" ASC"),
                            "desc" => s.push_str(" DESC"),
                            "nullsfirst" => s.push_str(" NULLS FIRST"),
                            "nullslast" => s.push_str(" NULLS LAST"),
                            other => return Err(ApiError::bad_request(format!("unknown order modifier \"{other}\""))),
                        }
                    }
                    p.order.push(s);
                }
            }
            "limit" => p.limit = Some(v.parse().map_err(|_| ApiError::bad_request("limit must be a number"))?),
            "offset" => p.offset = Some(v.parse().map_err(|_| ApiError::bad_request("offset must be a number"))?),
            "on_conflict" => {
                p.on_conflict = Some(v.split(',').map(|c| check_col(info, c.trim())).collect::<ApiResult<_>>()?)
            }
            "all" => p.all = v == "true" || v.is_empty(),
            k if RESERVED.contains(&k) => {}
            col => p.filters.push(filter_sql(info, col, &v)?),
        }
    }
    Ok(p)
}

fn where_clause(p: &Parsed) -> String {
    if p.filters.is_empty() {
        String::new()
    } else {
        format!(" WHERE {}", p.filters.join(" AND "))
    }
}

async fn run(db: &Arc<Db>, identity: Identity, sql: String) -> ApiResult<Vec<QueryResult>> {
    let engine = db.engine.clone();
    let outcomes = tokio::task::spawn_blocking(move || {
        let mut session = Session::new(identity);
        engine.execute(&mut session, &sql)
    })
    .await
    .map_err(|e| ApiError::internal(e.to_string()))?;
    let mut out = Vec::new();
    for o in outcomes {
        match o.result {
            Ok(r) => out.push(r),
            Err(e) => return Err(ApiError { status: status_for(e.kind), code: e.kind.code(), message: e.message }),
        }
    }
    Ok(out)
}

fn to_objects(r: &QueryResult) -> Vec<J> {
    match r {
        QueryResult::Rows { columns, rows } => rows
            .iter()
            .map(|row| {
                let mut m = Map::new();
                for (c, v) in columns.iter().zip(row) {
                    m.insert(c.name.clone(), v.to_json());
                }
                J::Object(m)
            })
            .collect(),
        _ => vec![],
    }
}

fn prefer(headers: &HeaderMap, what: &str) -> bool {
    headers.get_all("prefer").iter().filter_map(|v| v.to_str().ok()).any(|v| v.contains(what))
}

pub async fn get(
    State(s): State<Arc<AppState>>,
    auth: Auth,
    Path(table): Path<String>,
    RawQuery(raw): RawQuery,
    headers: HeaderMap,
) -> ApiResult<Response> {
    let info = table_info(&auth.db, &table)?;
    let p = parse(&info, &raw)?;
    let mut sql = format!("SELECT {} FROM {}{}", p.select, quote_ident(&table), where_clause(&p));
    if !p.order.is_empty() {
        sql.push_str(&format!(" ORDER BY {}", p.order.join(", ")));
    }
    let limit = p.limit.unwrap_or(1000).min(s.config.max_result_rows as u64);
    sql.push_str(&format!(" LIMIT {limit}"));
    if let Some(o) = p.offset {
        sql.push_str(&format!(" OFFSET {o}"));
    }
    let want_count = prefer(&headers, "count=exact");
    if want_count {
        sql.push_str(&format!("; SELECT count(*) FROM {}{}", quote_ident(&table), where_clause(&p)));
    }
    let results = run(&auth.db, auth.identity, sql).await?;
    let rows = to_objects(&results[0]);
    let mut resp = Json(J::Array(rows.clone())).into_response();
    if want_count {
        let total = results.get(1).and_then(|r| r.rows().first().and_then(|r| r[0].as_i64().ok().flatten())).unwrap_or(0);
        let start = p.offset.unwrap_or(0);
        let range = if rows.is_empty() { format!("*/{total}") } else { format!("{start}-{}/{total}", start + rows.len() as u64 - 1) };
        resp.headers_mut().insert("content-range", HeaderValue::from_str(&range).unwrap());
        resp.headers_mut().insert("x-total-count", HeaderValue::from_str(&total.to_string()).unwrap());
    }
    Ok(resp)
}

fn body_json(body: &Bytes) -> ApiResult<J> {
    serde_json::from_slice(body).map_err(|e| ApiError::bad_request(format!("invalid JSON body: {e}")))
}

pub async fn post(
    _: State<Arc<AppState>>,
    auth: Auth,
    Path(table): Path<String>,
    RawQuery(raw): RawQuery,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<Response> {
    let info = table_info(&auth.db, &table)?;
    let p = parse(&info, &raw)?;
    let objects: Vec<Map<String, J>> = match body_json(&body)? {
        J::Object(m) => vec![m],
        J::Array(items) => items
            .into_iter()
            .map(|i| match i {
                J::Object(m) => Ok(m),
                _ => Err(ApiError::bad_request("array items must be objects")),
            })
            .collect::<ApiResult<_>>()?,
        _ => return Err(ApiError::bad_request("body must be an object or an array of objects")),
    };
    if objects.is_empty() {
        return Err(ApiError::bad_request("nothing to insert"));
    }
    let mut cols: Vec<String> = Vec::new();
    for o in &objects {
        for k in o.keys() {
            if !cols.contains(k) {
                check_col(&info, k)?;
                cols.push(k.clone());
            }
        }
    }
    let rows: Vec<String> = objects
        .iter()
        .map(|o| {
            let vals: Vec<String> = cols.iter().map(|c| o.get(c).map(literal).unwrap_or_else(|| "DEFAULT".into())).collect();
            format!("({})", vals.join(", "))
        })
        .collect();
    let col_list: Vec<String> = cols.iter().map(|c| quote_ident(c)).collect();
    let mut sql = if cols.is_empty() {
        format!("INSERT INTO {} DEFAULT VALUES", quote_ident(&table))
    } else {
        format!("INSERT INTO {} ({}) VALUES {}", quote_ident(&table), col_list.join(", "), rows.join(", "))
    };
    let merge = prefer(&headers, "resolution=merge-duplicates");
    let ignore = prefer(&headers, "resolution=ignore-duplicates");
    if merge || ignore {
        let target = p.on_conflict.clone().unwrap_or_default();
        let target_sql = if target.is_empty() { String::new() } else { format!(" ({})", target.join(", ")) };
        if ignore {
            sql.push_str(&format!(" ON CONFLICT{target_sql} DO NOTHING"));
        } else {
            if target.is_empty() {
                return Err(ApiError::bad_request("merge-duplicates needs ?on_conflict=<columns>"));
            }
            let sets: Vec<String> = col_list
                .iter()
                .filter(|c| !target.contains(c))
                .map(|c| format!("{c} = excluded.{c}"))
                .collect();
            if sets.is_empty() {
                sql.push_str(&format!(" ON CONFLICT{target_sql} DO NOTHING"));
            } else {
                sql.push_str(&format!(" ON CONFLICT{target_sql} DO UPDATE SET {}", sets.join(", ")));
            }
        }
    }
    sql.push_str(&format!(" RETURNING {}", p.select));
    let results = run(&auth.db, auth.identity, sql).await?;
    Ok((StatusCode::CREATED, Json(J::Array(to_objects(&results[0])))).into_response())
}

pub async fn patch(
    _: State<Arc<AppState>>,
    auth: Auth,
    Path(table): Path<String>,
    RawQuery(raw): RawQuery,
    body: Bytes,
) -> ApiResult<Response> {
    let info = table_info(&auth.db, &table)?;
    let p = parse(&info, &raw)?;
    if p.filters.is_empty() && !p.all {
        return Err(ApiError::bad_request("PATCH without filters would update every row; add a filter or ?all=true"));
    }
    let J::Object(m) = body_json(&body)? else {
        return Err(ApiError::bad_request("body must be an object"));
    };
    if m.is_empty() {
        return Err(ApiError::bad_request("nothing to update"));
    }
    let sets: Vec<String> = m.iter().map(|(k, v)| Ok(format!("{} = {}", check_col(&info, k)?, literal(v)))).collect::<ApiResult<_>>()?;
    let sql = format!("UPDATE {} SET {}{} RETURNING {}", quote_ident(&table), sets.join(", "), where_clause(&p), p.select);
    let results = run(&auth.db, auth.identity, sql).await?;
    Ok(Json(J::Array(to_objects(&results[0]))).into_response())
}

pub async fn delete(
    _: State<Arc<AppState>>,
    auth: Auth,
    Path(table): Path<String>,
    RawQuery(raw): RawQuery,
) -> ApiResult<Response> {
    let info = table_info(&auth.db, &table)?;
    let p = parse(&info, &raw)?;
    if p.filters.is_empty() && !p.all {
        return Err(ApiError::bad_request("DELETE without filters would delete every row; add a filter or ?all=true"));
    }
    let sql = format!("DELETE FROM {}{} RETURNING {}", quote_ident(&table), where_clause(&p), p.select);
    let results = run(&auth.db, auth.identity, sql).await?;
    Ok(Json(J::Array(to_objects(&results[0]))).into_response())
}
