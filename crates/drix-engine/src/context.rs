//! Per-statement execution context.

use crate::catalog::Catalog;
use crate::plan::Planned;
use drix_core::{err, Result, Value};
use drix_storage::PageRead;
use serde::Serialize;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

/// Who is running a statement.
#[derive(Debug, Clone, Serialize)]
pub struct Identity {
    pub user: String,
    pub user_id: String,
    pub superuser: bool,
    pub bypass_rls: bool,
    /// Effective roles: the user itself, roles it is a member of, `public`, ...
    pub roles: Vec<String>,
    /// The signed-in user. Unlike `user`, this does not change inside
    /// SECURITY DEFINER functions (`session_user`, `current_user_id()`).
    pub session_user: String,
    pub session_user_id: String,
}

impl Identity {
    pub fn system() -> Identity {
        Identity {
            user: "system".into(),
            user_id: "00000000-0000-0000-0000-000000000000".into(),
            superuser: true,
            bypass_rls: true,
            roles: vec!["system".into(), "public".into()],
            session_user: "system".into(),
            session_user_id: "00000000-0000-0000-0000-000000000000".into(),
        }
    }

    pub fn skips_rls(&self) -> bool {
        self.superuser || self.bypass_rls
    }

    pub fn has_role(&self, r: &str) -> bool {
        r == "public" || self.roles.iter().any(|x| x == r)
    }
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct NodeStats {
    pub rows: u64,
    pub loops: u64,
    pub nanos: u128,
}

/// State shared by every context of one statement (including nested function calls).
#[derive(Default)]
pub struct Shared {
    pub func_plans: RefCell<HashMap<String, Rc<Planned>>>,
    pub func_results: RefCell<HashMap<(String, Vec<u8>), Value>>,
    pub analyze: RefCell<Option<HashMap<usize, NodeStats>>>,
    pub rls_stack: RefCell<Vec<String>>,
    pub rows_scanned: Cell<u64>,
}

pub struct Ctx<'a> {
    pub pages: &'a dyn PageRead,
    pub catalog: &'a Catalog,
    pub identity: &'a Identity,
    pub shared: &'a Shared,
    /// Statement timestamp: `now()` is stable within a statement.
    pub now: i64,
    pub params: &'a [Value],
    pub param_names: &'a [String],
    pub depth: usize,
}

impl<'a> Ctx<'a> {
    pub fn new(pages: &'a dyn PageRead, catalog: &'a Catalog, identity: &'a Identity, shared: &'a Shared, now: i64) -> Self {
        Ctx { pages, catalog, identity, shared, now, params: &[], param_names: &[], depth: 0 }
    }

    pub fn param(&self, i: usize) -> Result<Value> {
        self.params
            .get(i.wrapping_sub(1))
            .cloned()
            .ok_or_else(|| err!(Semantic, "there is no parameter ${i}"))
    }
}

/// Row environment for expression evaluation; `parent` links to enclosing query rows
/// for correlated sub-queries.
pub struct Env<'a> {
    pub row: &'a [Value],
    pub parent: Option<&'a Env<'a>>,
}

impl<'a> Env<'a> {
    pub fn new(row: &'a [Value], parent: Option<&'a Env<'a>>) -> Self {
        Env { row, parent }
    }
}

pub const EMPTY_ROW: &[Value] = &[];
