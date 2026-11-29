//! INSERT / UPDATE / DELETE with constraint enforcement and row-level security.

use crate::catalog::{Catalog, IndexDef, TableDef};
use crate::context::{Ctx, Env, Identity, Shared, EMPTY_ROW};
use crate::eval::{eval, eval_bool};
use crate::exec;
use crate::plan::BExpr;
use crate::planner::{self, bind, check_privilege, Scope, ScopeCol};
use crate::result::{ChangeEvent, ColumnInfo, QueryResult};
use drix_core::encoding::{encode_key, encode_key_value, encode_row, encode_rowid, rowid_from_index_key, KEY_MAX_BYTE};
use drix_core::{err, Result, Row, Value};
use drix_sql::ast::*;
use drix_storage::{btree, WriteTxn};
use std::cmp::Ordering;

/// Mutable state of a write transaction while a statement runs.
pub struct Tx<'a> {
    pub w: &'a mut WriteTxn,
    pub cat: &'a mut Catalog,
    pub changes: &'a mut Vec<ChangeEvent>,
    pub identity: &'a Identity,
    pub shared: &'a Shared,
    pub now: i64,
}

impl<'a> Tx<'a> {
    pub fn ctx(&self) -> Ctx<'_> {
        Ctx::new(&*self.w, &*self.cat, self.identity, self.shared, self.now)
    }
}

// ---------- low level row & index maintenance ----------

pub fn index_key(t: &TableDef, idx: &IndexDef, row: &[Value], rowid: i64) -> Result<Vec<u8>> {
    let mut k = Vec::new();
    for c in &idx.columns {
        encode_key_value(&mut k, &row[t.col(c)?]);
    }
    k.extend_from_slice(&encode_rowid(rowid));
    Ok(k)
}

fn index_prefix(t: &TableDef, idx: &IndexDef, row: &[Value]) -> Result<Option<Vec<u8>>> {
    let mut k = Vec::new();
    for c in &idx.columns {
        let v = &row[t.col(c)?];
        if v.is_null() {
            return Ok(None);
        }
        encode_key_value(&mut k, v);
    }
    Ok(Some(k))
}

fn prefix_end(p: &[u8]) -> Vec<u8> {
    let mut e = p.to_vec();
    e.extend_from_slice(&[KEY_MAX_BYTE; 9]);
    e
}

pub fn raw_insert(w: &mut WriteTxn, t: &TableDef, rowid: i64, row: &[Value]) -> Result<()> {
    btree::insert(w, t.root, &encode_rowid(rowid), &encode_row(row))?;
    for idx in &t.indexes {
        btree::insert(w, idx.root, &index_key(t, idx, row, rowid)?, &[])?;
    }
    Ok(())
}

fn raw_delete(w: &mut WriteTxn, t: &TableDef, rowid: i64, row: &[Value]) -> Result<()> {
    btree::delete(w, t.root, &encode_rowid(rowid))?;
    for idx in &t.indexes {
        btree::delete(w, idx.root, &index_key(t, idx, row, rowid)?)?;
    }
    Ok(())
}

fn raw_update(w: &mut WriteTxn, t: &TableDef, rowid: i64, old: &[Value], new: &[Value]) -> Result<()> {
    for idx in &t.indexes {
        let ok = index_key(t, idx, old, rowid)?;
        let nk = index_key(t, idx, new, rowid)?;
        if ok != nk {
            btree::delete(w, idx.root, &ok)?;
            btree::insert(w, idx.root, &nk, &[])?;
        }
    }
    btree::insert(w, t.root, &encode_rowid(rowid), &encode_row(new))?;
    Ok(())
}

/// Rows of `t` whose `cols` equal `vals` (uses an index when one fits).
pub fn find_rows(ctx: &Ctx, t: &TableDef, cols: &[usize], vals: &[Value]) -> Result<Vec<(i64, Row)>> {
    let ncols = t.columns.len();
    let names: Vec<&str> = cols.iter().map(|&c| t.columns[c].name.as_str()).collect();
    let idx = t
        .indexes
        .iter()
        .find(|i| i.columns.len() >= names.len() && i.columns.iter().zip(&names).all(|(a, b)| a == b));
    let mut out = Vec::new();
    if let Some(idx) = idx {
        let mut probe = Vec::with_capacity(vals.len());
        for (v, &c) in vals.iter().zip(cols) {
            probe.push(v.cast_to(t.columns[c].ty)?);
        }
        let prefix = encode_key(&probe);
        let mut cur = btree::Cursor::seek(ctx.pages, idx.root, Some(&prefix), Some(prefix_end(&prefix)))?;
        while let Some(k) = cur.next_key(ctx.pages)? {
            let rowid = rowid_from_index_key(&k)?;
            if let Some(b) = btree::get(ctx.pages, t.root, &encode_rowid(rowid))? {
                let mut r = drix_core::encoding::decode_row(&b)?;
                r.resize(ncols, Value::Null);
                out.push((rowid, r));
            }
        }
        return Ok(out);
    }
    let mut cur = btree::Cursor::seek(ctx.pages, t.root, None, None)?;
    while let Some((k, b)) = cur.next(ctx.pages)? {
        let mut r = drix_core::encoding::decode_row(&b)?;
        r.resize(ncols, Value::Null);
        let hit = cols
            .iter()
            .zip(vals)
            .all(|(&c, v)| r[c].sql_cmp(v).ok().flatten() == Some(Ordering::Equal));
        if hit {
            out.push((drix_core::encoding::decode_rowid(&k)?, r));
        }
    }
    Ok(out)
}

/// First unique index (other than for `exclude`) that already holds the row's key.
fn unique_conflict(ctx: &Ctx, t: &TableDef, row: &[Value], exclude: Option<i64>) -> Result<Option<(String, i64)>> {
    for idx in t.indexes.iter().filter(|i| i.unique) {
        let Some(prefix) = index_prefix(t, idx, row)? else { continue };
        let mut cur = btree::Cursor::seek(ctx.pages, idx.root, Some(&prefix), Some(prefix_end(&prefix)))?;
        while let Some(k) = cur.next_key(ctx.pages)? {
            let rowid = rowid_from_index_key(&k)?;
            if Some(rowid) != exclude {
                return Ok(Some((idx.name.clone(), rowid)));
            }
        }
    }
    Ok(None)
}

fn load_row(ctx: &Ctx, t: &TableDef, rowid: i64) -> Result<Row> {
    let b = btree::get(ctx.pages, t.root, &encode_rowid(rowid))?.ok_or_else(|| err!(Internal, "row {rowid} vanished"))?;
    let mut r = drix_core::encoding::decode_row(&b)?;
    r.resize(t.columns.len(), Value::Null);
    Ok(r)
}

fn describe_key(t: &TableDef, idx_name: &str, row: &[Value]) -> String {
    let idx = t.indexes.iter().find(|i| i.name == idx_name);
    match idx {
        Some(i) => {
            let cols = i.columns.join(", ");
            let vals: Vec<String> = i.columns.iter().filter_map(|c| t.column_index(c)).map(|c| row[c].to_text()).collect();
            format!("Key ({cols})=({}) already exists.", vals.join(", "))
        }
        None => String::new(),
    }
}

// ---------- per-statement prepared constraints ----------

struct Prepared {
    checks: Vec<(String, BExpr)>,
    defaults: Vec<Option<BExpr>>,
}

fn prepare(ctx: &Ctx, t: &TableDef) -> Result<Prepared> {
    let scope = Scope::for_table(t, &t.name);
    let mut checks = Vec::new();
    for c in &t.checks {
        checks.push((c.name.clone(), bind(&drix_sql::parse_expr(&c.expr)?, &scope, ctx)?));
    }
    let mut defaults = Vec::new();
    for c in &t.columns {
        defaults.push(match &c.default {
            Some(d) => Some(bind(&drix_sql::parse_expr(d)?, &Scope::empty(), ctx)?),
            None => None,
        });
    }
    Ok(Prepared { checks, defaults })
}

/// Coerce types and enforce NOT NULL, length and CHECK constraints.
fn validate_row(ctx: &Ctx, t: &TableDef, p: &Prepared, row: &mut Row) -> Result<()> {
    for (i, c) in t.columns.iter().enumerate() {
        let v = std::mem::replace(&mut row[i], Value::Null);
        let v = v.cast_to(c.ty).map_err(|e| err!(Type, "column \"{}\": {}", c.name, e.message))?;
        if v.is_null() && !c.nullable {
            return Err(err!(
                Constraint,
                "null value in column \"{}\" of relation \"{}\" violates not-null constraint",
                c.name,
                t.name
            ));
        }
        if let (Some(max), Value::Text(s)) = (c.max_len, &v) {
            if s.chars().count() > max as usize {
                return Err(err!(Constraint, "value too long for type {} in column \"{}\"", c.type_display, c.name));
            }
        }
        row[i] = v;
    }
    for (name, chk) in &p.checks {
        let v = eval(chk, &Env::new(row, None), ctx)?;
        if v == Value::Bool(false) {
            return Err(err!(Constraint, "new row for relation \"{}\" violates check constraint \"{name}\"", t.name));
        }
    }
    Ok(())
}

fn check_foreign_keys(ctx: &Ctx, t: &TableDef, row: &[Value], old: Option<&[Value]>) -> Result<()> {
    for fk in &t.foreign_keys {
        let cols: Vec<usize> = fk.columns.iter().map(|c| t.col(c)).collect::<Result<_>>()?;
        let vals: Vec<Value> = cols.iter().map(|&c| row[c].clone()).collect();
        if vals.iter().any(|v| v.is_null()) {
            continue;
        }
        if let Some(o) = old {
            if cols.iter().all(|&c| o[c] == row[c]) {
                continue;
            }
        }
        let parent = ctx.catalog.table(&fk.ref_table)?;
        let pcols: Vec<usize> = fk.ref_columns.iter().map(|c| parent.col(c)).collect::<Result<_>>()?;
        if find_rows(ctx, parent, &pcols, &vals)?.is_empty() {
            let shown: Vec<String> = vals.iter().map(|v| v.to_text()).collect();
            return Err(err!(
                Constraint,
                "insert or update on table \"{}\" violates foreign key constraint \"{}\": key ({})=({}) is not present in table \"{}\"",
                t.name,
                fk.name,
                fk.columns.join(", "),
                shown.join(", "),
                fk.ref_table
            ));
        }
    }
    Ok(())
}

fn rls_check(ctx: &Ctx, t: &TableDef, cmd: PolicyCommand, row: &[Value]) -> Result<()> {
    if let Some(pred) = planner::rls_predicate(ctx, t, cmd, true)? {
        if !eval_bool(&pred, &Env::new(row, None), ctx)? {
            return Err(err!(Permission, "new row violates row-level security policy for table \"{}\"", t.name));
        }
    }
    Ok(())
}

// ---------- RETURNING ----------

fn returning(ctx: &Ctx, t: &TableDef, alias: &str, items: &[SelectItem]) -> Result<Option<(Vec<ColumnInfo>, Vec<BExpr>)>> {
    if items.is_empty() {
        return Ok(None);
    }
    let scope = Scope::for_table(t, alias);
    let mut cols = Vec::new();
    let mut exprs = Vec::new();
    for item in items {
        match item {
            SelectItem::Wildcard | SelectItem::QualifiedWildcard(_) => {
                for (i, c) in t.columns.iter().enumerate() {
                    cols.push(ColumnInfo { name: c.name.clone(), ty: Some(c.ty), table: Some(t.name.clone()) });
                    exprs.push(BExpr::Col(i));
                }
            }
            SelectItem::Expr { expr, alias } => {
                let b = bind(expr, &scope, ctx)?;
                let name = alias.clone().unwrap_or_else(|| match expr {
                    Expr::Column { name, .. } => name.clone(),
                    _ => "?column?".into(),
                });
                let sc: Vec<ScopeCol> = scope.cols.clone();
                cols.push(ColumnInfo { name, ty: planner::infer_type(&b, &sc), table: None });
                exprs.push(b);
            }
        }
    }
    Ok(Some((cols, exprs)))
}

fn project_returning(ctx: &Ctx, exprs: &[BExpr], row: &[Value]) -> Result<Row> {
    let env = Env::new(row, None);
    exprs.iter().map(|e| eval(e, &env, ctx)).collect()
}

fn finish(tag: &str, count: u64, ret: Option<(Vec<ColumnInfo>, Vec<BExpr>)>, rows: Vec<Row>) -> QueryResult {
    match ret {
        Some((columns, _)) => QueryResult::Rows { columns, rows },
        None => QueryResult::Command { tag: tag.into(), rows_affected: count, message: None },
    }
}

thread_local! {
    static COLUMN_NAMES: std::cell::RefCell<Option<(String, Vec<String>, std::sync::Arc<Vec<String>>)>> = const { std::cell::RefCell::new(None) };
}

/// Column names shared by all change events of a table (avoids cloning them per row).
fn column_names(t: &TableDef) -> std::sync::Arc<Vec<String>> {
    COLUMN_NAMES.with(|c| {
        let mut c = c.borrow_mut();
        if let Some((name, cols, arc)) = c.as_ref() {
            if name == &t.name && cols.len() == t.columns.len() && cols.iter().zip(&t.columns).all(|(a, b)| *a == b.name) {
                return arc.clone();
            }
        }
        let cols: Vec<String> = t.columns.iter().map(|c| c.name.clone()).collect();
        let arc = std::sync::Arc::new(cols.clone());
        *c = Some((t.name.clone(), cols, arc.clone()));
        arc
    })
}

fn change(t: &TableDef, op: &str, new: Option<Row>, old: Option<Row>, ts: i64) -> ChangeEvent {
    ChangeEvent {
        table: t.name.clone(),
        op: op.into(),
        columns: column_names(t),
        new,
        old,
        ts,
    }
}

// ---------- INSERT ----------

pub fn insert(tx: &mut Tx, ins: &Insert) -> Result<QueryResult> {
    let t = tx.cat.table(&ins.table)?.clone();
    let ncols = t.columns.len();
    let (prepared, ret, sources, conflict_assign, conflict_where) = {
        let ctx = tx.ctx();
        check_privilege(&ctx, &t, Privilege::Insert)?;
        let targets: Vec<usize> = if ins.columns.is_empty() {
            (0..ncols).collect()
        } else {
            let mut v = Vec::new();
            for c in &ins.columns {
                let i = t.col(c)?;
                if v.contains(&i) {
                    return Err(err!(Semantic, "column \"{c}\" specified more than once"));
                }
                v.push(i);
            }
            v
        };
        let prepared = prepare(&ctx, &t)?;
        let ret = returning(&ctx, &t, &t.name, &ins.returning)?;
        // Evaluate the source rows. None = use the column default.
        let mut sources: Vec<Vec<Option<Value>>> = Vec::new();
        let empty = Scope::empty();
        let env = Env::new(EMPTY_ROW, None);
        let mut add = |vals: Vec<Option<Value>>| -> Result<()> {
            if vals.len() > targets.len() {
                return Err(err!(Semantic, "INSERT has more expressions than target columns"));
            }
            let mut full = vec![None; ncols];
            for (v, &c) in vals.into_iter().zip(&targets) {
                full[c] = Some(v);
            }
            sources.push(full.into_iter().map(|x| x.flatten()).collect());
            Ok(())
        };
        match &ins.source {
            InsertSource::Values(rows) => {
                for r in rows {
                    let mut vals = Vec::with_capacity(r.len());
                    for e in r {
                        let b = bind(e, &empty, &ctx)?;
                        vals.push(if b == BExpr::Default { None } else { Some(eval(&b, &env, &ctx)?) });
                    }
                    add(vals)?;
                }
            }
            InsertSource::Query(q) => {
                let planned = planner::plan_query(q, &ctx, None)?;
                for r in exec::run(&planned.plan, &ctx, None)? {
                    add(r.into_iter().map(Some).collect())?;
                }
            }
            InsertSource::DefaultValues => add(Vec::new())?,
        }
        // ON CONFLICT DO UPDATE assignments see [existing row | excluded row]
        let (mut assign, mut cwhere) = (None, None);
        if let Some(OnConflict { update: Some(sets), update_where, .. }) = &ins.on_conflict {
            let mut cols = Scope::for_table(&t, &t.name).cols;
            cols.extend(Scope::for_table(&t, "excluded").cols);
            let scope = Scope::new(cols, None);
            let mut a = Vec::new();
            for (c, e) in sets {
                a.push((t.col(c)?, bind(e, &scope, &ctx)?));
            }
            assign = Some(a);
            if let Some(w) = update_where {
                cwhere = Some(bind(w, &scope, &ctx)?);
            }
        }
        (prepared, ret, sources, assign, cwhere)
    };

    let mut count = 0u64;
    let mut out_rows = Vec::new();
    for src in sources {
        // fill defaults & serials
        let mut row: Row = Vec::with_capacity(ncols);
        for (i, v) in src.into_iter().enumerate() {
            let col = &t.columns[i];
            let v = match v {
                Some(v) => {
                    if col.serial {
                        if let Ok(Some(n)) = v.as_i64() {
                            let def = tx.cat.table_mut(&t.name)?;
                            let cur = def.serials.entry(col.name.clone()).or_insert(0);
                            *cur = (*cur).max(n);
                        }
                    }
                    v
                }
                None if col.serial => {
                    let def = tx.cat.table_mut(&t.name)?;
                    let cur = def.serials.entry(col.name.clone()).or_insert(0);
                    *cur += 1;
                    Value::Int(*cur)
                }
                None => match &prepared.defaults[i] {
                    Some(d) => {
                        let ctx = tx.ctx();
                        eval(d, &Env::new(EMPTY_ROW, None), &ctx)?
                    }
                    None => Value::Null,
                },
            };
            row.push(v);
        }
        let conflict = {
            let ctx = tx.ctx();
            validate_row(&ctx, &t, &prepared, &mut row)?;
            rls_check(&ctx, &t, PolicyCommand::Insert, &row)?;
            check_foreign_keys(&ctx, &t, &row, None)?;
            unique_conflict(&ctx, &t, &row, None)?
        };
        if let Some((idx_name, existing_id)) = conflict {
            let Some(oc) = &ins.on_conflict else {
                return Err(err!(
                    Constraint,
                    "duplicate key value violates unique constraint \"{idx_name}\". {}",
                    describe_key(&t, &idx_name, &row)
                ));
            };
            if !oc.columns.is_empty() {
                let idx = t.indexes.iter().find(|i| i.name == idx_name).unwrap();
                let mut a = idx.columns.clone();
                let mut b = oc.columns.clone();
                a.sort();
                b.sort();
                if a != b {
                    return Err(err!(
                        Constraint,
                        "duplicate key value violates unique constraint \"{idx_name}\" (not covered by ON CONFLICT target)"
                    ));
                }
            }
            let Some(assign) = &conflict_assign else { continue }; // DO NOTHING
            let new = {
                let ctx = tx.ctx();
                let existing = load_row(&ctx, &t, existing_id)?;
                let mut combined = existing.clone();
                combined.extend(row.iter().cloned());
                let env = Env::new(&combined, None);
                if let Some(w) = &conflict_where {
                    if !eval_bool(w, &env, &ctx)? {
                        continue;
                    }
                }
                if let Some(pred) = planner::rls_predicate(&ctx, &t, PolicyCommand::Update, false)? {
                    if !eval_bool(&pred, &Env::new(&existing, None), &ctx)? {
                        return Err(err!(Permission, "row-level security policy prevents updating the conflicting row in \"{}\"", t.name));
                    }
                }
                let mut new = existing.clone();
                for (c, e) in assign {
                    new[*c] = if *e == BExpr::Default {
                        match &prepared.defaults[*c] {
                            Some(d) => eval(d, &Env::new(EMPTY_ROW, None), &ctx)?,
                            None => Value::Null,
                        }
                    } else {
                        eval(e, &env, &ctx)?
                    };
                }
                (existing, new)
            };
            let new = apply_update(tx, &t, &prepared, existing_id, new.0, new.1, true)?;
            count += 1;
            if let Some((_, exprs)) = &ret {
                let ctx = tx.ctx();
                out_rows.push(project_returning(&ctx, exprs, &new)?);
            }
            continue;
        }
        let rowid = {
            let def = tx.cat.table_mut(&t.name)?;
            let id = def.next_rowid;
            def.next_rowid += 1;
            def.row_count += 1;
            id
        };
        raw_insert(tx.w, &t, rowid, &row)?;
        count += 1;
        if let Some((_, exprs)) = &ret {
            let ctx = tx.ctx();
            out_rows.push(project_returning(&ctx, exprs, &row)?);
        }
        tx.changes.push(change(&t, "INSERT", Some(row), None, tx.now));
    }
    Ok(finish("INSERT", count, ret, out_rows))
}

/// Validate and write an updated row. Returns the final (coerced) row.
fn apply_update(tx: &mut Tx, t: &TableDef, p: &Prepared, rowid: i64, old: Row, mut new: Row, check_rls: bool) -> Result<Row> {
    {
        let ctx = tx.ctx();
        validate_row(&ctx, t, p, &mut new)?;
        if check_rls {
            rls_check(&ctx, t, PolicyCommand::Update, &new)?;
        }
        check_foreign_keys(&ctx, t, &new, Some(&old))?;
        if let Some((idx_name, _)) = unique_conflict(&ctx, t, &new, Some(rowid))? {
            return Err(err!(
                Constraint,
                "duplicate key value violates unique constraint \"{idx_name}\". {}",
                describe_key(t, &idx_name, &new)
            ));
        }
        // referenced keys must not change while children point at them
        for (child, fk) in ctx.catalog.referencing(&t.name) {
            let pcols: Vec<usize> = fk.ref_columns.iter().map(|c| t.col(c)).collect::<Result<_>>()?;
            if pcols.iter().all(|&c| old[c] == new[c]) {
                continue;
            }
            let ct = ctx.catalog.table(&child)?;
            let ccols: Vec<usize> = fk.columns.iter().map(|c| ct.col(c)).collect::<Result<_>>()?;
            let vals: Vec<Value> = pcols.iter().map(|&c| old[c].clone()).collect();
            if !find_rows(&ctx, ct, &ccols, &vals)?.is_empty() {
                return Err(err!(
                    Constraint,
                    "update on table \"{}\" violates foreign key constraint \"{}\" on table \"{child}\"",
                    t.name,
                    fk.name
                ));
            }
        }
    }
    raw_update(tx.w, t, rowid, &old, &new)?;
    tx.changes.push(change(t, "UPDATE", Some(new.clone()), Some(old), tx.now));
    Ok(new)
}

// ---------- UPDATE ----------

pub fn update(tx: &mut Tx, u: &Update) -> Result<QueryResult> {
    let t = tx.cat.table(&u.table)?.clone();
    let ncols = t.columns.len();
    let alias = u.alias.clone().unwrap_or_else(|| t.name.clone());
    let (prepared, ret, work) = {
        let ctx = tx.ctx();
        check_privilege(&ctx, &t, Privilege::Update)?;
        let scope = Scope::for_table(&t, &alias);
        let conj = match &u.selection {
            Some(w) => vec![bind(w, &scope, &ctx)?],
            None => vec![],
        };
        let plan = planner::plan_table_scan(&t, conj, true, PolicyCommand::Update, &ctx)?;
        let mut assigns = Vec::new();
        for (c, e) in &u.assignments {
            assigns.push((t.col(c)?, bind(e, &scope, &ctx)?));
        }
        let prepared = prepare(&ctx, &t)?;
        let ret = returning(&ctx, &t, &alias, &u.returning)?;
        let mut work = Vec::new();
        for mut r in exec::run(&plan, &ctx, None)? {
            let rowid = match r.pop() {
                Some(Value::Int(i)) => i,
                _ => return Err(err!(Internal, "missing rowid")),
            };
            let env = Env::new(&r, None);
            let mut new = r.clone();
            for (c, e) in &assigns {
                new[*c] = if *e == BExpr::Default {
                    match &prepared.defaults[*c] {
                        Some(d) => eval(d, &Env::new(EMPTY_ROW, None), &ctx)?,
                        None => Value::Null,
                    }
                } else {
                    eval(e, &env, &ctx)?
                };
            }
            debug_assert_eq!(new.len(), ncols);
            work.push((rowid, r, new));
        }
        (prepared, ret, work)
    };
    let mut out_rows = Vec::new();
    let count = work.len() as u64;
    for (rowid, old, new) in work {
        let new = apply_update(tx, &t, &prepared, rowid, old, new, true)?;
        if let Some((_, exprs)) = &ret {
            let ctx = tx.ctx();
            out_rows.push(project_returning(&ctx, exprs, &new)?);
        }
    }
    Ok(finish("UPDATE", count, ret, out_rows))
}

// ---------- DELETE ----------

pub fn delete(tx: &mut Tx, d: &Delete) -> Result<QueryResult> {
    let t = tx.cat.table(&d.table)?.clone();
    let alias = d.alias.clone().unwrap_or_else(|| t.name.clone());
    let (ret, work) = {
        let ctx = tx.ctx();
        check_privilege(&ctx, &t, Privilege::Delete)?;
        let scope = Scope::for_table(&t, &alias);
        let conj = match &d.selection {
            Some(w) => vec![bind(w, &scope, &ctx)?],
            None => vec![],
        };
        let plan = planner::plan_table_scan(&t, conj, true, PolicyCommand::Delete, &ctx)?;
        let ret = returning(&ctx, &t, &alias, &d.returning)?;
        let mut work = Vec::new();
        for mut r in exec::run(&plan, &ctx, None)? {
            let rowid = match r.pop() {
                Some(Value::Int(i)) => i,
                _ => return Err(err!(Internal, "missing rowid")),
            };
            work.push((rowid, r));
        }
        (ret, work)
    };
    let mut out_rows = Vec::new();
    let count = work.len() as u64;
    for (rowid, row) in work {
        if let Some((_, exprs)) = &ret {
            let ctx = tx.ctx();
            out_rows.push(project_returning(&ctx, exprs, &row)?);
        }
        delete_cascade(tx, &t.name, rowid, row, 0)?;
    }
    Ok(finish("DELETE", count, ret, out_rows))
}

fn delete_cascade(tx: &mut Tx, table: &str, rowid: i64, row: Row, depth: usize) -> Result<()> {
    if depth > 64 {
        return Err(err!(Constraint, "foreign key cascade is too deep"));
    }
    let t = tx.cat.table(table)?.clone();
    raw_delete(tx.w, &t, rowid, &row)?;
    {
        let def = tx.cat.table_mut(table)?;
        def.row_count = def.row_count.saturating_sub(1);
    }
    tx.changes.push(change(&t, "DELETE", None, Some(row.clone()), tx.now));
    let refs = tx.cat.referencing(table);
    for (child, fk) in refs {
        let pcols: Vec<usize> = fk.ref_columns.iter().map(|c| t.col(c)).collect::<Result<_>>()?;
        let vals: Vec<Value> = pcols.iter().map(|&c| row[c].clone()).collect();
        if vals.iter().any(|v| v.is_null()) {
            continue;
        }
        let (ct, children) = {
            let ctx = tx.ctx();
            let ct = ctx.catalog.table(&child)?.clone();
            let ccols: Vec<usize> = fk.columns.iter().map(|c| ct.col(c)).collect::<Result<_>>()?;
            let rows = find_rows(&ctx, &ct, &ccols, &vals)?;
            (ct, rows)
        };
        if children.is_empty() {
            continue;
        }
        match fk.on_delete.as_str() {
            "cascade" => {
                for (cid, crow) in children {
                    delete_cascade(tx, &child, cid, crow, depth + 1)?;
                }
            }
            "set null" => {
                let prepared = {
                    let ctx = tx.ctx();
                    prepare(&ctx, &ct)?
                };
                for (cid, crow) in children {
                    let mut new = crow.clone();
                    for c in &fk.columns {
                        new[ct.col(c)?] = Value::Null;
                    }
                    apply_update(tx, &ct, &prepared, cid, crow, new, false)?;
                }
            }
            _ => {
                return Err(err!(
                    Constraint,
                    "update or delete on table \"{table}\" violates foreign key constraint \"{}\" on table \"{child}\"",
                    fk.name
                ))
            }
        }
    }
    Ok(())
}

/// Insert a fully-formed row bypassing privilege/RLS checks (used by ALTER TABLE rewrites).
pub fn rebuild_table(tx: &mut Tx, name: &str, rows: Vec<(i64, Row)>) -> Result<()> {
    let t = tx.cat.table(name)?.clone();
    btree::clear(tx.w, t.root)?;
    for idx in &t.indexes {
        btree::clear(tx.w, idx.root)?;
    }
    for (rowid, row) in rows {
        btree::insert(tx.w, t.root, &encode_rowid(rowid), &encode_row(&row))?;
        for idx in &t.indexes {
            btree::insert(tx.w, idx.root, &index_key(&t, idx, &row, rowid)?, &[])?;
        }
    }
    Ok(())
}

pub fn all_rows(ctx: &Ctx, t: &TableDef) -> Result<Vec<(i64, Row)>> {
    let mut out = Vec::new();
    let mut cur = btree::Cursor::seek(ctx.pages, t.root, None, None)?;
    while let Some((k, v)) = cur.next(ctx.pages)? {
        let mut r = drix_core::encoding::decode_row(&v)?;
        r.resize(t.columns.len(), Value::Null);
        out.push((drix_core::encoding::decode_rowid(&k)?, r));
    }
    Ok(out)
}
