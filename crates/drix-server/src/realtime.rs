//! Realtime change feed over WebSocket.
//!
//! Client → server:
//!   {"type":"subscribe","id":"s1","table":"notes","events":["INSERT","UPDATE"],"filter":"owner=eq.alice"}
//!   {"type":"unsubscribe","id":"s1"}
//!   {"type":"ping"}
//! Server → client:
//!   {"type":"hello","user":...}
//!   {"type":"subscribed","id":"s1"}
//!   {"type":"change","subscription":"s1","table":"notes","op":"INSERT","new":{...},"old":null,"ts":"..."}
//!   {"type":"error","message":"..."}
//!
//! Every event is checked against the subscriber's SELECT privilege and RLS policies
//! before it is delivered. Subscribing to table "*" (all tables) requires a superuser.

use crate::state::{AppState, Auth, Db};
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::State;
use axum::response::Response;
use drix_core::Value;
use drix_engine::{ChangeEvent, Identity};
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{json, Map, Value as J};
use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use tokio::sync::broadcast::error::RecvError;

#[derive(Deserialize)]
struct ClientMsg {
    #[serde(rename = "type")]
    kind: String,
    id: Option<String>,
    table: Option<String>,
    events: Option<Vec<String>>,
    filter: Option<String>,
}

#[derive(Clone)]
struct Sub {
    table: String,
    events: Option<Vec<String>>,
    filter: Option<(String, String, String)>,
}

pub async fn handler(ws: WebSocketUpgrade, State(s): State<Arc<AppState>>, auth: Auth) -> Response {
    ws.on_upgrade(move |socket| client(socket, s, auth.db, auth.identity))
}

fn row_obj(columns: &[String], row: &Option<Vec<Value>>) -> J {
    match row {
        None => J::Null,
        Some(r) => {
            let mut m = Map::new();
            for (c, v) in columns.iter().zip(r) {
                m.insert(c.clone(), v.to_json());
            }
            J::Object(m)
        }
    }
}

fn filter_matches(sub: &Sub, ev: &ChangeEvent) -> bool {
    let Some((col, op, val)) = &sub.filter else { return true };
    let Some(i) = ev.columns.iter().position(|c| c == col) else { return false };
    let row = ev.new.as_ref().or(ev.old.as_ref());
    let Some(v) = row.and_then(|r| r.get(i)) else { return false };
    let text = v.to_text();
    let num = |s: &str| s.parse::<f64>().ok();
    match op.as_str() {
        "eq" => text == *val,
        "neq" => text != *val,
        "in" => val.trim_matches(|c| c == '(' || c == ')').split(',').any(|x| x.trim() == text),
        "gt" | "gte" | "lt" | "lte" => match (v.as_f64(), num(val)) {
            (Some(a), Some(b)) => match op.as_str() {
                "gt" => a > b,
                "gte" => a >= b,
                "lt" => a < b,
                _ => a <= b,
            },
            _ => false,
        },
        "is" => val == "null" && v.is_null(),
        _ => false,
    }
}

fn parse_filter(f: &str) -> Option<(String, String, String)> {
    let (col, rest) = f.split_once('=')?;
    let (op, val) = rest.split_once('.')?;
    Some((col.trim().to_string(), op.to_string(), val.to_string()))
}

async fn client(socket: WebSocket, state: Arc<AppState>, db: Arc<Db>, identity: Identity) {
    state.ws_clients.fetch_add(1, Ordering::Relaxed);
    let (mut tx, mut rx) = socket.split();
    let mut feed = db.changes.subscribe();
    let mut subs: HashMap<String, Sub> = HashMap::new();
    let send = |v: J| Message::Text(v.to_string().into());
    let _ = tx.send(send(json!({ "type": "hello", "user": identity.user, "database": db.name }))).await;
    loop {
        tokio::select! {
            msg = rx.next() => {
                let text = match msg {
                    Some(Ok(Message::Text(t))) => t.to_string(),
                    Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                    _ => continue,
                };
                let m: ClientMsg = match serde_json::from_str(&text) {
                    Ok(m) => m,
                    Err(e) => {
                        let _ = tx.send(send(json!({"type": "error", "message": format!("invalid message: {e}")}))).await;
                        continue;
                    }
                };
                match m.kind.as_str() {
                    "ping" => { let _ = tx.send(send(json!({"type": "pong"}))).await; }
                    "subscribe" => {
                        let id = m.id.unwrap_or_else(|| format!("sub{}", subs.len() + 1));
                        let table = m.table.unwrap_or_default();
                        let err = if table.is_empty() {
                            Some("subscribe needs a table".to_string())
                        } else if table == "*" && !identity.superuser {
                            Some("only superusers can subscribe to all tables".to_string())
                        } else if table != "*" && !db.engine.catalog().tables.contains_key(&table) {
                            Some(format!("table \"{table}\" does not exist"))
                        } else {
                            None
                        };
                        if let Some(e) = err {
                            let _ = tx.send(send(json!({"type": "error", "id": id, "message": e}))).await;
                            continue;
                        }
                        let filter = m.filter.as_deref().and_then(parse_filter);
                        let events = m.events.map(|v| v.into_iter().map(|e| e.to_uppercase()).collect());
                        subs.insert(id.clone(), Sub { table: table.clone(), events, filter });
                        let _ = tx.send(send(json!({"type": "subscribed", "id": id, "table": table}))).await;
                    }
                    "unsubscribe" => {
                        if let Some(id) = m.id {
                            subs.remove(&id);
                            let _ = tx.send(send(json!({"type": "unsubscribed", "id": id}))).await;
                        }
                    }
                    other => {
                        let _ = tx.send(send(json!({"type": "error", "message": format!("unknown message type {other}")}))).await;
                    }
                }
            }
            batch = feed.recv() => {
                let events = match batch {
                    Ok(b) => b,
                    Err(RecvError::Lagged(n)) => {
                        let _ = tx.send(send(json!({"type": "error", "message": format!("connection too slow, {n} change batches were dropped")}))).await;
                        continue;
                    }
                    Err(RecvError::Closed) => break,
                };
                if subs.is_empty() {
                    continue;
                }
                let mut pending: Vec<(String, ChangeEvent)> = Vec::new();
                for ev in events.iter() {
                    for (id, sub) in &subs {
                        let table_ok = sub.table == "*" || sub.table == ev.table;
                        let op_ok = sub.events.as_ref().is_none_or(|e| e.contains(&ev.op));
                        if table_ok && op_ok && filter_matches(sub, ev) {
                            pending.push((id.clone(), ev.clone()));
                        }
                    }
                }
                if pending.is_empty() {
                    continue;
                }
                let engine = db.engine.clone();
                let ident = identity.clone();
                let visible = tokio::task::spawn_blocking(move || {
                    pending
                        .into_iter()
                        .filter(|(_, ev)| {
                            ident.skips_rls() && ident.superuser
                                || ev.new.as_ref().or(ev.old.as_ref()).is_some_and(|row| engine.row_visible(&ident, &ev.table, row))
                        })
                        .collect::<Vec<_>>()
                })
                .await
                .unwrap_or_default();
                for (id, ev) in visible {
                    let msg = json!({
                        "type": "change",
                        "subscription": id,
                        "table": ev.table,
                        "op": ev.op,
                        "new": row_obj(&ev.columns, &ev.new),
                        "old": row_obj(&ev.columns, &ev.old),
                        "ts": drix_core::format_timestamp(ev.ts, true),
                    });
                    if tx.send(send(msg)).await.is_err() {
                        break;
                    }
                }
            }
        }
    }
    state.ws_clients.fetch_sub(1, Ordering::Relaxed);
}
