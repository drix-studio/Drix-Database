//! Snapshots of the whole database.

use crate::state::{ApiError, ApiResult, Db};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupInfo {
    pub id: String,
    pub label: String,
    pub created_at: String,
    pub size_bytes: u64,
    pub automatic: bool,
    pub tables: usize,
    pub rows: u64,
}

pub fn dir(db: &Db) -> PathBuf {
    db.dir.join("backups")
}

fn valid_id(id: &str) -> ApiResult<()> {
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return Err(ApiError::bad_request("invalid backup id"));
    }
    Ok(())
}

pub fn file_path(db: &Db, id: &str) -> ApiResult<PathBuf> {
    valid_id(id)?;
    let p = dir(db).join(id).join("drix.db");
    if !p.exists() {
        return Err(ApiError::not_found(format!("backup {id} not found")));
    }
    Ok(p)
}

pub fn create(db: &Db, label: &str, automatic: bool, keep: usize) -> ApiResult<BackupInfo> {
    let now = chrono::Utc::now();
    let id = format!("{}-{}", now.format("%Y%m%d-%H%M%S"), &crate::token::random_token(4).to_lowercase());
    let d = dir(db).join(&id);
    std::fs::create_dir_all(&d).map_err(|e| ApiError::internal(e.to_string()))?;
    let size = db.engine.backup_to(&d.join("drix.db"))?;
    let cat = db.engine.catalog();
    let info = BackupInfo {
        id,
        label: if label.trim().is_empty() { "Manual snapshot".into() } else { label.trim().chars().take(120).collect() },
        created_at: now.to_rfc3339(),
        size_bytes: size,
        automatic,
        tables: cat.tables.len(),
        rows: cat.tables.values().map(|t| t.row_count).sum(),
    };
    std::fs::write(d.join("manifest.json"), serde_json::to_vec_pretty(&info).unwrap())
        .map_err(|e| ApiError::internal(e.to_string()))?;
    if automatic {
        prune(db, keep);
    }
    Ok(info)
}

fn prune(db: &Db, keep: usize) {
    let mut autos: Vec<BackupInfo> = list(db).into_iter().filter(|b| b.automatic).collect();
    autos.sort_by(|a, b| b.created_at.cmp(&a.created_at));
    for old in autos.into_iter().skip(keep.max(1)) {
        let _ = std::fs::remove_dir_all(dir(db).join(&old.id));
    }
}

pub fn list(db: &Db) -> Vec<BackupInfo> {
    let mut out = Vec::new();
    if let Ok(rd) = std::fs::read_dir(dir(db)) {
        for e in rd.flatten() {
            if let Ok(text) = std::fs::read_to_string(e.path().join("manifest.json")) {
                if let Ok(info) = serde_json::from_str::<BackupInfo>(&text) {
                    out.push(info);
                }
            }
        }
    }
    out.sort_by(|a, b| b.created_at.cmp(&a.created_at));
    out
}

pub fn restore(db: &Db, id: &str) -> ApiResult<()> {
    let p = file_path(db, id)?;
    // Safety net: snapshot the current data before overwriting it.
    create(db, &format!("Before restoring {id}"), false, 0)?;
    db.engine.restore_from(&p)?;
    Ok(())
}

pub fn delete(db: &Db, id: &str) -> ApiResult<()> {
    valid_id(id)?;
    let d = dir(db).join(id);
    if !d.exists() {
        return Err(ApiError::not_found(format!("backup {id} not found")));
    }
    std::fs::remove_dir_all(d).map_err(|e| ApiError::internal(e.to_string()))
}
