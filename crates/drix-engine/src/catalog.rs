//! System catalog: tables, indexes, constraints, functions, policies, roles, API keys
//! and saved queries. Persisted as JSON documents in the catalog B+tree.

use drix_core::{err, DataType, Result};
use drix_sql::ast::Privilege;
use drix_storage::{btree, PageId, PageRead, PageWrite};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ColumnDef {
    pub name: String,
    pub ty: DataType,
    /// Type as the user wrote it, e.g. `VARCHAR(200)`.
    pub type_display: String,
    pub nullable: bool,
    pub default: Option<String>,
    pub serial: bool,
    pub max_len: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IndexDef {
    pub name: String,
    pub columns: Vec<String>,
    pub unique: bool,
    pub primary: bool,
    pub root: PageId,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ForeignKeyDef {
    pub name: String,
    pub columns: Vec<String>,
    pub ref_table: String,
    pub ref_columns: Vec<String>,
    /// "no action" | "restrict" | "cascade" | "set null"
    pub on_delete: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CheckDef {
    pub name: String,
    pub expr: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PolicyDef {
    pub name: String,
    /// "ALL" | "SELECT" | "INSERT" | "UPDATE" | "DELETE"
    pub command: String,
    pub roles: Vec<String>,
    pub using: Option<String>,
    pub check: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TableDef {
    pub id: u32,
    pub name: String,
    pub columns: Vec<ColumnDef>,
    pub root: PageId,
    pub next_rowid: i64,
    pub row_count: u64,
    pub indexes: Vec<IndexDef>,
    pub foreign_keys: Vec<ForeignKeyDef>,
    pub checks: Vec<CheckDef>,
    pub rls_enabled: bool,
    pub policies: Vec<PolicyDef>,
    /// role -> privileges
    pub grants: BTreeMap<String, Vec<String>>,
    /// serial column -> last issued value
    pub serials: BTreeMap<String, i64>,
    pub created_at: i64,
}

impl TableDef {
    pub fn column_index(&self, name: &str) -> Option<usize> {
        self.columns.iter().position(|c| c.name == name)
    }

    pub fn col(&self, name: &str) -> Result<usize> {
        self.column_index(name)
            .ok_or_else(|| err!(Semantic, "column \"{name}\" of table \"{}\" does not exist", self.name))
    }

    pub fn primary_key(&self) -> Option<&IndexDef> {
        self.indexes.iter().find(|i| i.primary)
    }

    pub fn has_grant(&self, role: &str, p: Privilege) -> bool {
        self.grants.get(role).is_some_and(|v| v.iter().any(|x| x == p.as_str()))
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FunctionDef {
    pub name: String,
    pub params: Vec<(String, DataType)>,
    pub returns: DataType,
    pub body: String,
    /// "immutable" | "stable" | "volatile"
    pub volatility: String,
    pub security_definer: bool,
    pub owner: String,
    pub created_at: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RoleDef {
    pub name: String,
    pub id: String,
    pub login: bool,
    pub superuser: bool,
    pub bypass_rls: bool,
    pub password_hash: Option<String>,
    pub member_of: Vec<String>,
    pub builtin: bool,
    pub created_at: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApiKeyDef {
    pub id: String,
    pub name: String,
    /// "anon" | "service"
    pub kind: String,
    /// First characters of the key, shown in the UI.
    pub prefix: String,
    /// SHA-style hash of the full key (computed by the server).
    pub hash: String,
    pub created_at: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SavedQuery {
    pub id: String,
    pub name: String,
    pub sql: String,
    pub owner: String,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Catalog {
    pub tables: BTreeMap<String, TableDef>,
    pub functions: BTreeMap<String, FunctionDef>,
    pub roles: BTreeMap<String, RoleDef>,
    pub api_keys: BTreeMap<String, ApiKeyDef>,
    pub saved_queries: BTreeMap<String, SavedQuery>,
    pub settings: BTreeMap<String, String>,
    pub next_table_id: u32,
}

const P_TABLE: &str = "t:";
const P_FUNC: &str = "f:";
const P_ROLE: &str = "r:";
const P_KEY: &str = "k:";
const P_QUERY: &str = "q:";
const P_SETTING: &str = "s:";
const K_NEXT_ID: &str = "x:next_table_id";

fn to_json<T: Serialize>(v: &T) -> Vec<u8> {
    serde_json::to_vec(v).expect("catalog serialization cannot fail")
}

fn from_json<T: for<'de> Deserialize<'de>>(key: &str, b: &[u8]) -> Result<T> {
    serde_json::from_slice(b).map_err(|e| err!(Corrupt, "catalog entry {key} is invalid: {e}"))
}

impl Catalog {
    pub fn load<R: PageRead + ?Sized>(r: &R, root: PageId) -> Result<Catalog> {
        let mut c = Catalog { next_table_id: 1, ..Default::default() };
        let mut cur = btree::Cursor::seek(r, root, None, None)?;
        while let Some((k, v)) = cur.next(r)? {
            let key = String::from_utf8_lossy(&k).to_string();
            if let Some(name) = key.strip_prefix(P_TABLE) {
                c.tables.insert(name.to_string(), from_json(&key, &v)?);
            } else if let Some(name) = key.strip_prefix(P_FUNC) {
                c.functions.insert(name.to_string(), from_json(&key, &v)?);
            } else if let Some(name) = key.strip_prefix(P_ROLE) {
                c.roles.insert(name.to_string(), from_json(&key, &v)?);
            } else if let Some(id) = key.strip_prefix(P_KEY) {
                c.api_keys.insert(id.to_string(), from_json(&key, &v)?);
            } else if let Some(id) = key.strip_prefix(P_QUERY) {
                c.saved_queries.insert(id.to_string(), from_json(&key, &v)?);
            } else if let Some(name) = key.strip_prefix(P_SETTING) {
                c.settings.insert(name.to_string(), from_json(&key, &v)?);
            } else if key == K_NEXT_ID {
                c.next_table_id = from_json(&key, &v)?;
            }
        }
        Ok(c)
    }

    /// Write every entry that differs from `old` into the catalog tree.
    pub fn persist<W: PageWrite + ?Sized>(&self, w: &mut W, root: PageId, old: &Catalog) -> Result<()> {
        fn sync<W: PageWrite + ?Sized, T: Serialize + PartialEq>(
            w: &mut W,
            root: PageId,
            prefix: &str,
            new: &BTreeMap<String, T>,
            old: &BTreeMap<String, T>,
        ) -> Result<()> {
            for (k, v) in new {
                if old.get(k) != Some(v) {
                    btree::insert(w, root, format!("{prefix}{k}").as_bytes(), &to_json(v))?;
                }
            }
            for k in old.keys() {
                if !new.contains_key(k) {
                    btree::delete(w, root, format!("{prefix}{k}").as_bytes())?;
                }
            }
            Ok(())
        }
        sync(w, root, P_TABLE, &self.tables, &old.tables)?;
        sync(w, root, P_FUNC, &self.functions, &old.functions)?;
        sync(w, root, P_ROLE, &self.roles, &old.roles)?;
        sync(w, root, P_KEY, &self.api_keys, &old.api_keys)?;
        sync(w, root, P_QUERY, &self.saved_queries, &old.saved_queries)?;
        sync(w, root, P_SETTING, &self.settings, &old.settings)?;
        if self.next_table_id != old.next_table_id {
            btree::insert(w, root, K_NEXT_ID.as_bytes(), &to_json(&self.next_table_id))?;
        }
        Ok(())
    }

    pub fn table(&self, name: &str) -> Result<&TableDef> {
        self.tables.get(name).ok_or_else(|| err!(NotFound, "relation \"{name}\" does not exist"))
    }

    pub fn table_mut(&mut self, name: &str) -> Result<&mut TableDef> {
        self.tables.get_mut(name).ok_or_else(|| err!(NotFound, "relation \"{name}\" does not exist"))
    }

    pub fn role(&self, name: &str) -> Result<&RoleDef> {
        self.roles.get(name).ok_or_else(|| err!(NotFound, "role \"{name}\" does not exist"))
    }

    /// All (table, fk) pairs whose foreign key references `table`.
    pub fn referencing(&self, table: &str) -> Vec<(String, ForeignKeyDef)> {
        let mut out = Vec::new();
        for t in self.tables.values() {
            for fk in &t.foreign_keys {
                if fk.ref_table == table {
                    out.push((t.name.clone(), fk.clone()));
                }
            }
        }
        out
    }

    /// Effective role set for a role: itself, everything it is a member of
    /// (transitively), and `public`.
    pub fn effective_roles(&self, name: &str) -> Vec<String> {
        let mut out = vec![name.to_string()];
        let mut i = 0;
        while i < out.len() {
            if let Some(r) = self.roles.get(&out[i]) {
                for m in &r.member_of {
                    if !out.contains(m) {
                        out.push(m.clone());
                    }
                }
            }
            i += 1;
        }
        if !out.iter().any(|r| r == "public") {
            out.push("public".into());
        }
        out
    }
}
