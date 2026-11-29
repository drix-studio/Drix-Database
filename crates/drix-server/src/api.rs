//! JSON API handlers.

use crate::backup;
use crate::state::{ApiError, ApiResult, AppState, Auth, HistoryEntry, ServerSession};
use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use drix_engine::catalog::{ApiKeyDef, SavedQuery};
use drix_engine::{QueryResult, Session, StatementOutcome};
use serde::Deserialize;
use serde_json::{json, Value as J};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Instant;

pub fn outcome_json(o: &StatementOutcome, max_rows: usize) -> J {
    let elapsed_ms = o.elapsed.as_secs_f64() * 1000.0;
    match &o.result {
        Ok(QueryResult::Rows { columns, rows }) => {
            let truncated = rows.len() > max_rows;
            let data: Vec<J> = rows
                .iter()
                .take(max_rows)
                .map(|r| J::Array(r.iter().map(|v| v.to_json()).collect()))
                .collect();
            json!({
                "sql": o.sql, "kind": "rows", "columns": columns, "rows": data,
                "row_count": rows.len(), "truncated": truncated,
                "elapsed_ms": elapsed_ms, "rows_scanned": o.rows_scanned,
            })
        }
        Ok(QueryResult::Command { tag, rows_affected, message }) => json!({
            "sql": o.sql, "kind": "command", "tag": tag, "rows_affected": rows_affected,
            "message": message, "elapsed_ms": elapsed_ms,
        }),
        Ok(QueryResult::Explain { plan, text }) => json!({
            "sql": o.sql, "kind": "explain", "plan": plan, "text": text, "elapsed_ms": elapsed_ms,
        }),
        Err(e) => json!({
            "sql": o.sql, "kind": "error", "error": { "code": e.kind.code(), "message": e.message },
            "elapsed_ms": elapsed_ms,
        }),
    }
}

// ---------- health & auth ----------

pub async fn health(State(s): State<Arc<AppState>>) -> Json<J> {
    Json(json!({
        "status": "ok",
        "version": env!("CARGO_PKG_VERSION"),
        "uptime_seconds": s.started.elapsed().as_secs(),
    }))
}

#[derive(Deserialize)]
pub struct LoginBody {
    username: String,
    password: String,
    #[serde(default)]
    database: Option<String>,
}

pub async fn login(State(s): State<Arc<AppState>>, Json(b): Json<LoginBody>) -> ApiResult<Json<J>> {
    let db_name = b.database.clone().filter(|d| !d.trim().is_empty()).unwrap_or_else(|| crate::state::MAIN_DB.to_string());
    let db = s.db(&db_name)?;
    let engine = db.engine.clone();
    let (user, pass) = (b.username.clone(), b.password.clone());
    let res = tokio::task::spawn_blocking(move || engine.authenticate(&user, &pass))
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?;
    match res {
        Ok(session) => {
            let (token, exp) = s.issue_token(&session.identity.user, &db.name);
            s.log("info", format!("user {} signed in to {}", session.identity.user, db.name));
            Ok(Json(json!({
                "token": token,
                "expires_at": chrono::DateTime::from_timestamp(exp, 0).map(|d| d.to_rfc3339()),
                "server_admin": db.name == crate::state::MAIN_DB && s.is_server_admin(&session.identity.user),
                "database": db.name,
                "user": session.identity,
            })))
        }
        Err(e) => {
            s.log("warn", format!("failed sign-in for {}", b.username));
            Err(e.into())
        }
    }
}

pub async fn me(auth: Auth) -> Json<J> {
    Json(json!({ "user": auth.identity, "database": auth.db.name, "server_admin": auth.server_admin }))
}

// ---------- SQL ----------

#[derive(Deserialize)]
pub struct SqlBody {
    sql: String,
    #[serde(default)]
    max_rows: Option<usize>,
    /// Don't record this call in the query history (used by the Studio's own queries).
    #[serde(default)]
    silent: bool,
    /// Superusers may run the statement as another role (used by "Test as role").
    #[serde(default)]
    as_role: Option<String>,
}

pub async fn sql(State(s): State<Arc<AppState>>, Auth { mut identity, db, .. }: Auth, headers: HeaderMap, Json(b): Json<SqlBody>) -> ApiResult<Json<J>> {
    if let Some(role) = &b.as_role {
        if !identity.superuser {
            return Err(ApiError::forbidden("only superusers can run statements as another role"));
        }
        identity = db.engine.session_for(role)?.identity;
    }
    if b.sql.len() > 8 * 1024 * 1024 {
        return Err(ApiError::bad_request("query text too large"));
    }
    let max_rows = b.max_rows.unwrap_or(s.config.max_result_rows).min(s.config.max_result_rows.max(1));
    let session_id = headers.get("x-drix-session").and_then(|v| v.to_str().ok()).map(|v| v.to_string());
    let user = identity.user.clone();
    let engine = db.engine.clone();
    let sql_text = b.sql.clone();
    let start = Instant::now();
    let (outcomes, in_txn) = match session_id {
        Some(id) => {
            let entry = s.sessions.lock().get(&id).cloned().ok_or_else(|| ApiError::not_found("session not found or expired"))?;
            let owner = identity.user.clone();
            let db_name = db.name.clone();
            tokio::task::spawn_blocking(move || {
                let mut g = entry.blocking_lock();
                if g.owner != owner {
                    return Err(ApiError::forbidden("this session belongs to another user"));
                }
                if g.db != db_name {
                    return Err(ApiError::bad_request(format!("this session belongs to database \"{}\"", g.db)));
                }
                g.last_used = Instant::now();
                let out = engine.execute(&mut g.session, &sql_text);
                Ok((out, g.session.in_transaction()))
            })
            .await
            .map_err(|e| ApiError::internal(e.to_string()))??
        }
        None => tokio::task::spawn_blocking(move || {
            let mut session = Session::new(identity);
            let out = engine.execute(&mut session, &sql_text);
            let open = session.in_transaction();
            session.rollback();
            (out, open)
        })
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?,
    };
    let total = start.elapsed().as_secs_f64() * 1000.0;
    if !b.silent {
        let failed = outcomes.iter().find_map(|o| o.result.as_ref().err().map(|e| e.message.clone()));
        let rows = outcomes
            .iter()
            .map(|o| match &o.result {
                Ok(QueryResult::Rows { rows, .. }) => rows.len() as u64,
                Ok(QueryResult::Command { rows_affected, .. }) => *rows_affected,
                _ => 0,
            })
            .sum();
        db.record_history(HistoryEntry {
            id: uuid::Uuid::new_v4().to_string(),
            user,
            sql: b.sql.chars().take(20_000).collect(),
            ts: chrono::Utc::now().to_rfc3339(),
            elapsed_ms: total,
            ok: failed.is_none(),
            rows,
            error: failed,
        });
    }
    let results: Vec<J> = outcomes.iter().map(|o| outcome_json(o, max_rows)).collect();
    let warning = if in_txn && headers.get("x-drix-session").is_none() {
        Some("the transaction was left open at the end of the request and has been rolled back; use a session (x-drix-session) for multi-request transactions")
    } else {
        None
    };
    Ok(Json(json!({ "results": results, "elapsed_ms": total, "in_transaction": in_txn && warning.is_none(), "warning": warning })))
}

pub async fn create_session(State(s): State<Arc<AppState>>, Auth { identity, db, .. }: Auth) -> ApiResult<Json<J>> {
    let id = crate::token::random_token(32);
    let owner = identity.user.clone();
    let entry = ServerSession { session: Session::new(identity), owner, db: db.name.clone(), last_used: Instant::now() };
    s.sessions.lock().insert(id.clone(), Arc::new(tokio::sync::Mutex::new(entry)));
    Ok(Json(json!({ "session": id, "idle_timeout_seconds": 900 })))
}

pub async fn close_session(State(s): State<Arc<AppState>>, _auth: Auth, Path(id): Path<String>) -> ApiResult<StatusCode> {
    s.sessions.lock().remove(&id);
    Ok(StatusCode::NO_CONTENT)
}

pub async fn schema(_: State<Arc<AppState>>, Auth { identity, db, .. }: Auth) -> Json<J> {
    Json(db.engine.schema(&identity))
}

// ---------- history & saved queries ----------

#[derive(Deserialize)]
pub struct Limit {
    limit: Option<usize>,
}

pub async fn history(_: State<Arc<AppState>>, Auth { identity, db, .. }: Auth, Query(q): Query<Limit>) -> Json<J> {
    let limit = q.limit.unwrap_or(100).min(1000);
    let h = db.history.lock();
    let items: Vec<&HistoryEntry> =
        h.iter().rev().filter(|e| identity.superuser || e.user == identity.user).take(limit).collect();
    Json(json!({ "items": items }))
}

pub async fn clear_history(_: State<Arc<AppState>>, auth: Auth) -> ApiResult<StatusCode> {
    let db = auth.db.clone();
    auth.require_superuser()?;
    db.history.lock().clear();
    let _ = std::fs::remove_file(db.dir.join("history.jsonl"));
    Ok(StatusCode::NO_CONTENT)
}

pub async fn list_saved(_: State<Arc<AppState>>, Auth { identity, db, .. }: Auth) -> Json<J> {
    let cat = db.engine.catalog();
    let mut items: Vec<&SavedQuery> = cat.saved_queries.values().filter(|q| identity.superuser || q.owner == identity.user).collect();
    items.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    let items: Vec<J> = items
        .into_iter()
        .map(|q| {
            json!({
                "id": q.id, "name": q.name, "sql": q.sql, "owner": q.owner,
                "created_at": drix_core::format_timestamp(q.created_at, true),
                "updated_at": drix_core::format_timestamp(q.updated_at, true),
            })
        })
        .collect();
    Json(json!({ "items": items }))
}

#[derive(Deserialize)]
pub struct SavedBody {
    name: String,
    sql: String,
}

pub async fn upsert_saved(
    _: State<Arc<AppState>>,
    Auth { identity, db, .. }: Auth,
    id: Option<Path<String>>,
    Json(b): Json<SavedBody>,
) -> ApiResult<Json<J>> {
    let name = b.name.trim().to_string();
    if name.is_empty() {
        return Err(ApiError::bad_request("name is required"));
    }
    let id = id.map(|p| p.0).unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let engine = db.engine.clone();
    let user = identity.user.clone();
    let su = identity.superuser;
    let saved = tokio::task::spawn_blocking(move || {
        engine.update_catalog(|cat| {
            let now = chrono::Utc::now().timestamp_micros();
            let created = match cat.saved_queries.get(&id) {
                Some(existing) => {
                    if existing.owner != user && !su {
                        return Err(drix_core::err!(Permission, "this query belongs to another user"));
                    }
                    existing.created_at
                }
                None => now,
            };
            let q = SavedQuery { id: id.clone(), name, sql: b.sql, owner: user, created_at: created, updated_at: now };
            cat.saved_queries.insert(id, q.clone());
            Ok(q)
        })
    })
    .await
    .map_err(|e| ApiError::internal(e.to_string()))??;
    Ok(Json(json!({ "id": saved.id, "name": saved.name })))
}

pub async fn delete_saved(_: State<Arc<AppState>>, Auth { identity, db, .. }: Auth, Path(id): Path<String>) -> ApiResult<StatusCode> {
    let engine = db.engine.clone();
    tokio::task::spawn_blocking(move || {
        engine.update_catalog(|cat| {
            match cat.saved_queries.get(&id) {
                None => return Err(drix_core::err!(NotFound, "saved query not found")),
                Some(q) if q.owner != identity.user && !identity.superuser => {
                    return Err(drix_core::err!(Permission, "this query belongs to another user"))
                }
                _ => {}
            }
            cat.saved_queries.remove(&id);
            Ok(())
        })
    })
    .await
    .map_err(|e| ApiError::internal(e.to_string()))??;
    Ok(StatusCode::NO_CONTENT)
}

// ---------- API keys ----------

pub async fn list_keys(_: State<Arc<AppState>>, auth: Auth) -> ApiResult<Json<J>> {
    let db = auth.db.clone();
    auth.require_superuser()?;
    let cat = db.engine.catalog();
    let items: Vec<J> = cat
        .api_keys
        .values()
        .map(|k| {
            json!({
                "id": k.id, "name": k.name, "kind": k.kind, "prefix": k.prefix,
                "created_at": drix_core::format_timestamp(k.created_at, true),
            })
        })
        .collect();
    Ok(Json(json!({ "items": items })))
}

#[derive(Deserialize)]
pub struct KeyBody {
    name: String,
    kind: String,
}

pub async fn create_key(State(s): State<Arc<AppState>>, auth: Auth, Json(b): Json<KeyBody>) -> ApiResult<Json<J>> {
    let db = auth.db.clone();
    auth.require_superuser()?;
    if b.kind != "anon" && b.kind != "service" {
        return Err(ApiError::bad_request("kind must be \"anon\" or \"service\""));
    }
    let key = format!("drix_{}_{}", b.kind, crate::token::random_token(40));
    let def = ApiKeyDef {
        id: uuid::Uuid::new_v4().to_string(),
        name: if b.name.trim().is_empty() { format!("{} key", b.kind) } else { b.name.trim().to_string() },
        kind: b.kind.clone(),
        prefix: key.chars().take(14).collect(),
        hash: crate::token::hash_key(&key),
        created_at: chrono::Utc::now().timestamp_micros(),
    };
    let engine = db.engine.clone();
    let d = def.clone();
    tokio::task::spawn_blocking(move || engine.update_catalog(|cat| {
        cat.api_keys.insert(d.id.clone(), d);
        Ok(())
    }))
    .await
    .map_err(|e| ApiError::internal(e.to_string()))??;
    s.log("info", format!("{} API key \"{}\" created", def.kind, def.name));
    Ok(Json(json!({ "id": def.id, "name": def.name, "kind": def.kind, "key": key })))
}

pub async fn delete_key(_: State<Arc<AppState>>, auth: Auth, Path(id): Path<String>) -> ApiResult<StatusCode> {
    let db = auth.db.clone();
    auth.require_superuser()?;
    let engine = db.engine.clone();
    tokio::task::spawn_blocking(move || engine.update_catalog(|cat| {
        cat.api_keys.remove(&id).map(|_| ()).ok_or_else(|| drix_core::err!(NotFound, "API key not found"))
    }))
    .await
    .map_err(|e| ApiError::internal(e.to_string()))??;
    Ok(StatusCode::NO_CONTENT)
}

// ---------- metrics & logs ----------

pub async fn metrics(State(s): State<Arc<AppState>>, auth: Auth) -> ApiResult<Json<J>> {
    let db = auth.db.clone();
    auth.require_superuser()?;
    let st = &db.engine.stats;
    let store = db.engine.store().stats();
    let cat = db.engine.catalog();
    let series: Vec<_> = db.samples.lock().iter().cloned().collect();
    let hits = store.cache_hits as f64;
    let total_reads = hits + store.disk_reads as f64;
    Ok(Json(json!({
        "database": db.name,
        "version": env!("CARGO_PKG_VERSION"),
        "uptime_seconds": s.started.elapsed().as_secs(),
        "database": {
            "file_bytes": store.file_bytes,
            "wal_bytes": store.wal_bytes,
            "pages": store.page_count,
            "page_size": drix_storage::PAGE_SIZE,
            "cached_pages": store.cached_pages,
            "cache_hit_ratio": if total_reads > 0.0 { hits / total_reads } else { 1.0 },
            "commits": store.commits,
            "checkpoints": store.checkpoints,
            "tables": cat.tables.len(),
            "rows": cat.tables.values().map(|t| t.row_count).sum::<u64>(),
            "indexes": cat.tables.values().map(|t| t.indexes.len()).sum::<usize>(),
            "functions": cat.functions.len(),
            "policies": cat.tables.values().map(|t| t.policies.len()).sum::<usize>(),
            "roles": cat.roles.len(),
        },
        "engine": {
            "statements": st.statements.load(Ordering::Relaxed),
            "errors": st.errors.load(Ordering::Relaxed),
            "rows_returned": st.rows_returned.load(Ordering::Relaxed),
            "rows_written": st.rows_written.load(Ordering::Relaxed),
            "rows_scanned": st.rows_scanned.load(Ordering::Relaxed),
        },
        "connections": {
            "sessions": s.sessions.lock().len(),
            "realtime_clients": s.ws_clients.load(Ordering::Relaxed),
        },
        "tables": cat.tables.values().map(|t| json!({"name": t.name, "rows": t.row_count})).collect::<Vec<_>>(),
        "series": series,
    })))
}

pub async fn logs(State(s): State<Arc<AppState>>, auth: Auth, Query(q): Query<Limit>) -> ApiResult<Json<J>> {
    auth.require_superuser()?;
    let limit = q.limit.unwrap_or(200).min(1000);
    let logs = s.logs.lock();
    let items: Vec<_> = logs.iter().rev().take(limit).cloned().collect();
    Ok(Json(json!({ "items": items })))
}

// ---------- backups ----------

pub async fn list_backups(State(s): State<Arc<AppState>>, auth: Auth) -> ApiResult<Json<J>> {
    let db = auth.db.clone();
    auth.require_superuser()?;
    Ok(Json(json!({ "items": backup::list(&db), "auto_backup_hours": s.config.auto_backup_hours })))
}

#[derive(Deserialize, Default)]
pub struct BackupBody {
    #[serde(default)]
    label: String,
}

pub async fn create_backup(State(s): State<Arc<AppState>>, auth: Auth, body: Option<Json<BackupBody>>) -> ApiResult<Json<J>> {
    let db = auth.db.clone();
    auth.require_superuser()?;
    let label = body.map(|b| b.0.label).unwrap_or_default();
    let d = db.clone();
    let info = tokio::task::spawn_blocking(move || backup::create(&d, &label, false, 0))
        .await
        .map_err(|e| ApiError::internal(e.to_string()))??;
    s.log("info", format!("backup {} of {} created by {}", info.id, db.name, auth.identity.user));
    Ok(Json(serde_json::to_value(info).unwrap()))
}

pub async fn restore_backup(State(s): State<Arc<AppState>>, auth: Auth, Path(id): Path<String>) -> ApiResult<Json<J>> {
    let db = auth.db.clone();
    auth.require_superuser()?;
    let d = db.clone();
    let bid = id.clone();
    tokio::task::spawn_blocking(move || backup::restore(&d, &bid))
        .await
        .map_err(|e| ApiError::internal(e.to_string()))??;
    s.log("warn", format!("database restored from backup {id} by {}", auth.identity.user));
    Ok(Json(json!({ "restored": id })))
}

pub async fn delete_backup(State(s): State<Arc<AppState>>, auth: Auth, Path(id): Path<String>) -> ApiResult<StatusCode> {
    let db = auth.db.clone();
    auth.require_superuser()?;
    backup::delete(&db, &id)?;
    s.log("info", format!("backup {id} deleted by {}", auth.identity.user));
    Ok(StatusCode::NO_CONTENT)
}

pub async fn download_backup(_: State<Arc<AppState>>, auth: Auth, Path(id): Path<String>) -> ApiResult<Response> {
    let db = auth.db.clone();
    auth.require_superuser()?;
    let p = backup::file_path(&db, &id)?;
    let bytes = tokio::fs::read(&p).await.map_err(|e| ApiError::internal(e.to_string()))?;
    Ok((
        [
            (header::CONTENT_TYPE, "application/octet-stream".to_string()),
            (header::CONTENT_DISPOSITION, format!("attachment; filename=\"drix-{id}.db\"")),
        ],
        Body::from(bytes),
    )
        .into_response())
}

// ---------- databases ----------

fn database_json(db: &crate::state::Db) -> J {
    let store = db.engine.store().stats();
    let cat = db.engine.catalog();
    let created = std::fs::metadata(db.dir.join("drix.db"))
        .and_then(|m| m.created().or_else(|_| m.modified()))
        .ok()
        .map(|t| chrono::DateTime::<chrono::Utc>::from(t).to_rfc3339());
    json!({
        "name": db.name,
        "main": db.name == crate::state::MAIN_DB,
        "size_bytes": store.file_bytes + store.wal_bytes,
        "tables": cat.tables.len(),
        "rows": cat.tables.values().map(|t| t.row_count).sum::<u64>(),
        "users": cat.roles.values().filter(|r| r.login && !r.builtin).count(),
        "created_at": created,
    })
}

pub async fn list_databases(State(s): State<Arc<AppState>>, auth: Auth) -> Json<J> {
    let items: Vec<J> = if auth.server_admin {
        s.all_dbs().iter().map(|d| database_json(d)).collect()
    } else {
        vec![database_json(&auth.db)]
    };
    Json(json!({ "items": items, "can_manage": auth.server_admin }))
}

#[derive(Deserialize)]
pub struct DatabaseBody {
    name: String,
}

pub async fn create_database(State(s): State<Arc<AppState>>, auth: Auth, Json(b): Json<DatabaseBody>) -> ApiResult<Json<J>> {
    auth.require_server_admin()?;
    let name = b.name.trim().to_string();
    let st = s.clone();
    let n = name.clone();
    let db = tokio::task::spawn_blocking(move || st.create_database(&n))
        .await
        .map_err(|e| ApiError::internal(e.to_string()))??;
    s.log("info", format!("database {name} created by {}", auth.identity.user));
    Ok(Json(database_json(&db)))
}

pub async fn delete_database(State(s): State<Arc<AppState>>, auth: Auth, Path(name): Path<String>) -> ApiResult<Json<J>> {
    auth.require_server_admin()?;
    let st = s.clone();
    let n = name.clone();
    let moved = tokio::task::spawn_blocking(move || st.delete_database(&n))
        .await
        .map_err(|e| ApiError::internal(e.to_string()))??;
    s.log("warn", format!("database {name} deleted by {} (files moved to {})", auth.identity.user, moved.display()));
    Ok(Json(json!({ "deleted": name, "moved_to": moved.display().to_string() })))
}
