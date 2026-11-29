//! DDL and security statements.

use crate::auth;
use crate::catalog::*;
use crate::context::{Env, EMPTY_ROW};
use crate::dml::{all_rows, index_key, rebuild_table, Tx};
use crate::eval::eval;
use crate::planner::{bind, type_from_name, Scope};
use crate::result::{ColumnInfo, QueryResult};
use drix_core::{err, DataType, Result, Value};
use drix_sql::ast::*;
use drix_storage::btree;
use std::collections::BTreeMap;

fn require_superuser(tx: &Tx, what: &str) -> Result<()> {
    if tx.identity.superuser {
        Ok(())
    } else {
        Err(err!(Permission, "permission denied: only superusers can {what}"))
    }
}

fn valid_name(kind: &str, name: &str) -> Result<()> {
    if name.is_empty() || name.len() > 63 {
        return Err(err!(Semantic, "{kind} name must be 1-63 characters"));
    }
    if name.starts_with("__") || name.contains(':') {
        return Err(err!(Semantic, "invalid {kind} name \"{name}\""));
    }
    Ok(())
}

fn column_def(tx: &Tx, spec: &ColumnSpec) -> Result<ColumnDef> {
    valid_name("column", &spec.name)?;
    let (ty, serial) = DataType::from_sql_name(&spec.ty.name)
        .ok_or_else(|| err!(Semantic, "type \"{}\" does not exist", spec.ty.name))?;
    let max_len = match spec.ty.name.as_str() {
        "varchar" | "char" | "character" | "character varying" => spec.ty.modifiers.first().copied(),
        _ => None,
    };
    let default = match &spec.default {
        Some(e) => {
            let ctx = tx.ctx();
            let b = bind(e, &Scope::empty(), &ctx)
                .map_err(|x| err!(Semantic, "invalid DEFAULT for column \"{}\": {}", spec.name, x.message))?;
            // validate the default produces a compatible value
            if !b.has_volatile() {
                let v = eval(&b, &Env::new(EMPTY_ROW, None), &ctx)?;
                v.cast_to(ty).map_err(|x| err!(Type, "DEFAULT for column \"{}\": {}", spec.name, x.message))?;
            }
            Some(e.to_string())
        }
        None => None,
    };
    if serial && default.is_some() {
        return Err(err!(Semantic, "SERIAL column \"{}\" cannot have a DEFAULT", spec.name));
    }
    Ok(ColumnDef {
        name: spec.name.clone(),
        ty,
        type_display: if serial { spec.ty.name.to_uppercase() } else { spec.ty.to_string() },
        nullable: !(spec.not_null || spec.primary_key || serial),
        default,
        serial,
        max_len,
    })
}

fn fk_def(cat: &Catalog, table: &TableDef, cols: &[String], spec: &ForeignKeySpec) -> Result<ForeignKeyDef> {
    let parent = if spec.table == table.name { table } else { cat.table(&spec.table)? };
    let ref_cols = if spec.columns.is_empty() {
        parent
            .primary_key()
            .map(|p| p.columns.clone())
            .ok_or_else(|| err!(Semantic, "table \"{}\" has no primary key to reference", parent.name))?
    } else {
        spec.columns.clone()
    };
    if ref_cols.len() != cols.len() {
        return Err(err!(Semantic, "number of referencing and referenced columns for foreign key disagree"));
    }
    for (c, rc) in cols.iter().zip(&ref_cols) {
        let a = &table.columns[table.col(c)?];
        let b = &parent.columns[parent.col(rc)?];
        let compatible = a.ty == b.ty || (matches!(a.ty, DataType::Int | DataType::BigInt) && matches!(b.ty, DataType::Int | DataType::BigInt));
        if !compatible {
            return Err(err!(
                Semantic,
                "foreign key column \"{c}\" ({}) is incompatible with referenced column \"{rc}\" ({})",
                a.ty,
                b.ty
            ));
        }
    }
    if !parent.indexes.iter().any(|i| i.unique && i.columns == ref_cols) {
        return Err(err!(
            Semantic,
            "there is no unique constraint matching given keys for referenced table \"{}\"",
            parent.name
        ));
    }
    Ok(ForeignKeyDef {
        name: format!("{}_{}_fkey", table.name, cols.join("_")),
        columns: cols.to_vec(),
        ref_table: parent.name.clone(),
        ref_columns: ref_cols,
        on_delete: match spec.on_delete {
            RefAction::NoAction => "no action",
            RefAction::Restrict => "restrict",
            RefAction::Cascade => "cascade",
            RefAction::SetNull => "set null",
        }
        .into(),
    })
}

fn add_index(tx: &mut Tx, t: &mut TableDef, name: String, columns: Vec<String>, unique: bool, primary: bool) -> Result<()> {
    if t.indexes.iter().any(|i| i.name == name) || tx.cat.tables.values().any(|x| x.indexes.iter().any(|i| i.name == name)) {
        return Err(err!(AlreadyExists, "relation \"{name}\" already exists"));
    }
    for c in &columns {
        let col = &t.columns[t.col(c)?];
        if col.ty == DataType::Json {
            return Err(err!(Semantic, "cannot index JSON column \"{c}\""));
        }
    }
    let root = btree::create(tx.w)?;
    let idx = IndexDef { name: name.clone(), columns, unique, primary, root };
    // populate from existing rows
    let rows = {
        let ctx = tx.ctx();
        all_rows(&ctx, t)?
    };
    let mut seen = std::collections::HashSet::new();
    for (rowid, row) in &rows {
        if unique {
            let vals: Vec<Value> = idx.columns.iter().map(|c| row[t.column_index(c).unwrap()].clone()).collect();
            if !vals.iter().any(|v| v.is_null()) && !seen.insert(drix_core::encoding::encode_key(&vals)) {
                btree::destroy(tx.w, root)?;
                return Err(err!(Constraint, "could not create unique index \"{name}\": duplicate values exist"));
            }
        }
        btree::insert(tx.w, root, &index_key(t, &idx, row, *rowid)?, &[])?;
    }
    t.indexes.push(idx);
    Ok(())
}

pub fn create_table(tx: &mut Tx, ct: &CreateTable) -> Result<QueryResult> {
    require_superuser(tx, "create tables")?;
    valid_name("table", &ct.name)?;
    if tx.cat.tables.contains_key(&ct.name) {
        if ct.if_not_exists {
            return Ok(QueryResult::with_message("CREATE TABLE", format!("relation \"{}\" already exists, skipping", ct.name)));
        }
        return Err(err!(AlreadyExists, "relation \"{}\" already exists", ct.name));
    }
    if ct.columns.is_empty() {
        return Err(err!(Semantic, "a table needs at least one column"));
    }
    let mut columns = Vec::new();
    for spec in &ct.columns {
        if columns.iter().any(|c: &ColumnDef| c.name == spec.name) {
            return Err(err!(Semantic, "column \"{}\" specified more than once", spec.name));
        }
        columns.push(column_def(tx, spec)?);
    }
    let root = btree::create(tx.w)?;
    let id = tx.cat.next_table_id.max(1);
    tx.cat.next_table_id = id + 1;
    let mut t = TableDef {
        id,
        name: ct.name.clone(),
        columns,
        root,
        next_rowid: 1,
        row_count: 0,
        indexes: vec![],
        foreign_keys: vec![],
        checks: vec![],
        rls_enabled: false,
        policies: vec![],
        grants: BTreeMap::new(),
        serials: BTreeMap::new(),
        created_at: tx.now,
    };
    // primary key
    let mut pk: Option<Vec<String>> = None;
    for c in ct.columns.iter().filter(|c| c.primary_key) {
        if pk.is_some() {
            return Err(err!(Semantic, "multiple primary keys for table \"{}\" are not allowed", ct.name));
        }
        pk = Some(vec![c.name.clone()]);
    }
    for c in &ct.constraints {
        if let TableConstraint::PrimaryKey(cols) = c {
            if pk.is_some() {
                return Err(err!(Semantic, "multiple primary keys for table \"{}\" are not allowed", ct.name));
            }
            pk = Some(cols.clone());
        }
    }
    if let Some(cols) = pk {
        for c in &cols {
            let i = t.col(c)?;
            t.columns[i].nullable = false;
        }
        add_index(tx, &mut t, format!("{}_pkey", ct.name), cols, true, true)?;
    }
    for c in ct.columns.iter().filter(|c| c.unique && !c.primary_key) {
        add_index(tx, &mut t, format!("{}_{}_key", ct.name, c.name), vec![c.name.clone()], true, false)?;
    }
    let mut checks = Vec::new();
    for c in &ct.columns {
        if let Some(chk) = &c.check {
            checks.push(CheckDef { name: format!("{}_{}_check", ct.name, c.name), expr: chk.to_string() });
        }
    }
    let mut fks = Vec::new();
    for c in &ct.columns {
        if let Some(r) = &c.references {
            fks.push((vec![c.name.clone()], r.clone()));
        }
    }
    for (i, c) in ct.constraints.iter().enumerate() {
        match c {
            TableConstraint::Unique(cols) => {
                for col in cols {
                    t.col(col)?;
                }
                add_index(tx, &mut t, format!("{}_{}_key", ct.name, cols.join("_")), cols.clone(), true, false)?;
            }
            TableConstraint::Check(e) => checks.push(CheckDef { name: format!("{}_check{}", ct.name, i + 1), expr: e.to_string() }),
            TableConstraint::ForeignKey { columns, spec } => fks.push((columns.clone(), spec.clone())),
            TableConstraint::PrimaryKey(_) => {}
        }
    }
    // validate checks
    {
        let ctx = tx.ctx();
        let scope = Scope::for_table(&t, &t.name);
        for c in &checks {
            bind(&drix_sql::parse_expr(&c.expr)?, &scope, &ctx)
                .map_err(|e| err!(Semantic, "invalid CHECK constraint: {}", e.message))?;
        }
    }
    t.checks = checks;
    for (cols, spec) in fks {
        for c in &cols {
            t.col(c)?;
        }
        let fk = fk_def(tx.cat, &t, &cols, &spec)?;
        // index the referencing columns so cascades and checks stay fast
        if !t.indexes.iter().any(|i| i.columns.starts_with(&cols)) {
            add_index(tx, &mut t, format!("{}_{}_fkey_idx", ct.name, cols.join("_")), cols.clone(), false, false)?;
        }
        t.foreign_keys.push(fk);
    }
    tx.cat.tables.insert(ct.name.clone(), t);
    Ok(QueryResult::ok("CREATE TABLE"))
}

fn destroy_table_storage(tx: &mut Tx, t: &TableDef) -> Result<()> {
    btree::destroy(tx.w, t.root)?;
    for idx in &t.indexes {
        btree::destroy(tx.w, idx.root)?;
    }
    Ok(())
}

pub fn drop_table(tx: &mut Tx, names: &[String], if_exists: bool) -> Result<QueryResult> {
    require_superuser(tx, "drop tables")?;
    let mut skipped = Vec::new();
    for name in names {
        let Some(t) = tx.cat.tables.get(name).cloned() else {
            if if_exists {
                skipped.push(name.clone());
                continue;
            }
            return Err(err!(NotFound, "table \"{name}\" does not exist"));
        };
        for (child, fk) in tx.cat.referencing(name) {
            if child != *name && !names.contains(&child) {
                return Err(err!(
                    Constraint,
                    "cannot drop table {name} because constraint {} on table {child} depends on it",
                    fk.name
                ));
            }
        }
        destroy_table_storage(tx, &t)?;
        tx.cat.tables.remove(name);
    }
    Ok(if skipped.is_empty() {
        QueryResult::ok("DROP TABLE")
    } else {
        QueryResult::with_message("DROP TABLE", format!("table \"{}\" does not exist, skipping", skipped.join("\", \"")))
    })
}

pub fn truncate(tx: &mut Tx, table: &str) -> Result<QueryResult> {
    let t = tx.cat.table(table)?.clone();
    {
        let ctx = tx.ctx();
        crate::planner::check_privilege(&ctx, &t, Privilege::Delete)?;
        if crate::planner::rls_applies(&ctx, &t) {
            return Err(err!(Permission, "TRUNCATE is not allowed on a table with row level security for this role"));
        }
        for (child, fk) in ctx.catalog.referencing(table) {
            if child != table && ctx.catalog.table(&child)?.row_count > 0 {
                return Err(err!(Constraint, "cannot truncate a table referenced in a foreign key constraint ({} on {child})", fk.name));
            }
        }
    }
    btree::clear(tx.w, t.root)?;
    for idx in &t.indexes {
        btree::clear(tx.w, idx.root)?;
    }
    let def = tx.cat.table_mut(table)?;
    def.row_count = 0;
    Ok(QueryResult::ok("TRUNCATE"))
}

fn rename_in_expr(e: &Expr, from: &str, to: &str) -> Expr {
    let r = |x: &Expr| Box::new(rename_in_expr(x, from, to));
    match e {
        Expr::Column { table, name } if name == from => Expr::Column { table: table.clone(), name: to.to_string() },
        Expr::Unary { op, expr } => Expr::Unary { op: *op, expr: r(expr) },
        Expr::Binary { op, left, right } => Expr::Binary { op: *op, left: r(left), right: r(right) },
        Expr::IsNull { expr, negated } => Expr::IsNull { expr: r(expr), negated: *negated },
        Expr::InList { expr, list, negated } => Expr::InList {
            expr: r(expr),
            list: list.iter().map(|x| rename_in_expr(x, from, to)).collect(),
            negated: *negated,
        },
        Expr::InSubquery { expr, query, negated } => Expr::InSubquery { expr: r(expr), query: query.clone(), negated: *negated },
        Expr::Between { expr, low, high, negated } => Expr::Between { expr: r(expr), low: r(low), high: r(high), negated: *negated },
        Expr::Like { expr, pattern, negated, case_insensitive } => {
            Expr::Like { expr: r(expr), pattern: r(pattern), negated: *negated, case_insensitive: *case_insensitive }
        }
        Expr::Case { operand, whens, else_ } => Expr::Case {
            operand: operand.as_ref().map(|o| r(o)),
            whens: whens.iter().map(|(w, t)| (rename_in_expr(w, from, to), rename_in_expr(t, from, to))).collect(),
            else_: else_.as_ref().map(|x| r(x)),
        },
        Expr::Cast { expr, ty } => Expr::Cast { expr: r(expr), ty: ty.clone() },
        Expr::Function { name, args, distinct, star } => Expr::Function {
            name: name.clone(),
            args: args.iter().map(|x| rename_in_expr(x, from, to)).collect(),
            distinct: *distinct,
            star: *star,
        },
        other => other.clone(),
    }
}

fn rename_in_source(src: &str, from: &str, to: &str) -> Result<String> {
    Ok(rename_in_expr(&drix_sql::parse_expr(src)?, from, to).to_string())
}

pub fn alter_table(tx: &mut Tx, table: &str, op: &AlterOp) -> Result<QueryResult> {
    require_superuser(tx, "alter tables")?;
    let mut t = tx.cat.table(table)?.clone();
    match op {
        AlterOp::EnableRls => t.rls_enabled = true,
        AlterOp::DisableRls => t.rls_enabled = false,
        AlterOp::RenameTable(new) => {
            valid_name("table", new)?;
            if tx.cat.tables.contains_key(new) {
                return Err(err!(AlreadyExists, "relation \"{new}\" already exists"));
            }
            tx.cat.tables.remove(table);
            t.name = new.clone();
            for fk in t.foreign_keys.iter_mut() {
                if fk.ref_table == table {
                    fk.ref_table = new.clone();
                }
            }
            for other in tx.cat.tables.values_mut() {
                for fk in other.foreign_keys.iter_mut() {
                    if fk.ref_table == table {
                        fk.ref_table = new.clone();
                    }
                }
            }
            tx.cat.tables.insert(new.clone(), t);
            return Ok(QueryResult::ok("ALTER TABLE"));
        }
        AlterOp::RenameColumn { from, to } => {
            valid_name("column", to)?;
            let i = t.col(from)?;
            if t.column_index(to).is_some() {
                return Err(err!(AlreadyExists, "column \"{to}\" of relation \"{table}\" already exists"));
            }
            t.columns[i].name = to.clone();
            for idx in t.indexes.iter_mut() {
                for c in idx.columns.iter_mut() {
                    if c == from {
                        *c = to.clone();
                    }
                }
            }
            for fk in t.foreign_keys.iter_mut() {
                for c in fk.columns.iter_mut() {
                    if c == from {
                        *c = to.clone();
                    }
                }
                if fk.ref_table == table {
                    for c in fk.ref_columns.iter_mut() {
                        if c == from {
                            *c = to.clone();
                        }
                    }
                }
            }
            for c in t.checks.iter_mut() {
                c.expr = rename_in_source(&c.expr, from, to)?;
            }
            for p in t.policies.iter_mut() {
                if let Some(u) = &p.using {
                    p.using = Some(rename_in_source(u, from, to)?);
                }
                if let Some(c) = &p.check {
                    p.check = Some(rename_in_source(c, from, to)?);
                }
            }
            if let Some(v) = t.serials.remove(from) {
                t.serials.insert(to.clone(), v);
            }
            for other in tx.cat.tables.values_mut() {
                if other.name == table {
                    continue;
                }
                for fk in other.foreign_keys.iter_mut() {
                    if fk.ref_table == table {
                        for c in fk.ref_columns.iter_mut() {
                            if c == from {
                                *c = to.clone();
                            }
                        }
                    }
                }
            }
        }
        AlterOp::AddColumn(spec) => {
            if t.column_index(&spec.name).is_some() {
                return Err(err!(AlreadyExists, "column \"{}\" of relation \"{table}\" already exists", spec.name));
            }
            if spec.primary_key {
                return Err(err!(Semantic, "adding a PRIMARY KEY column to an existing table is not supported"));
            }
            let def = column_def(tx, spec)?;
            // compute the value for existing rows
            let rows = {
                let ctx = tx.ctx();
                all_rows(&ctx, &t)?
            };
            let mut new_rows = Vec::with_capacity(rows.len());
            let mut serial_val = 0i64;
            for (rowid, mut r) in rows {
                let v = if def.serial {
                    serial_val += 1;
                    Value::Int(serial_val)
                } else if let Some(d) = &def.default {
                    let ctx = tx.ctx();
                    let b = bind(&drix_sql::parse_expr(d)?, &Scope::empty(), &ctx)?;
                    eval(&b, &Env::new(EMPTY_ROW, None), &ctx)?.cast_to(def.ty)?
                } else {
                    Value::Null
                };
                if v.is_null() && !def.nullable {
                    return Err(err!(Constraint, "column \"{}\" contains null values; add a DEFAULT", def.name));
                }
                r.push(v);
                new_rows.push((rowid, r));
            }
            if def.serial {
                t.serials.insert(def.name.clone(), serial_val);
            }
            if let Some(chk) = &spec.check {
                t.checks.push(CheckDef { name: format!("{table}_{}_check", spec.name), expr: chk.to_string() });
            }
            t.columns.push(def);
            tx.cat.tables.insert(table.to_string(), t.clone());
            rebuild_table(tx, table, new_rows)?;
            if spec.unique {
                add_index(tx, &mut t, format!("{table}_{}_key", spec.name), vec![spec.name.clone()], true, false)?;
            }
            if let Some(r) = &spec.references {
                let fk = fk_def(tx.cat, &t, std::slice::from_ref(&spec.name), r)?;
                t.foreign_keys.push(fk);
            }
        }
        AlterOp::DropColumn { name, if_exists } => {
            let Some(i) = t.column_index(name) else {
                if *if_exists {
                    return Ok(QueryResult::with_message("ALTER TABLE", format!("column \"{name}\" does not exist, skipping")));
                }
                return Err(err!(NotFound, "column \"{name}\" of relation \"{table}\" does not exist"));
            };
            if t.columns.len() == 1 {
                return Err(err!(Semantic, "cannot drop the only column of a table"));
            }
            if t.primary_key().is_some_and(|p| p.columns.contains(name)) {
                return Err(err!(Semantic, "cannot drop column \"{name}\" because it is part of the primary key"));
            }
            for (child, fk) in tx.cat.referencing(table) {
                if fk.ref_columns.contains(name) {
                    return Err(err!(Semantic, "cannot drop column \"{name}\": foreign key {} on {child} depends on it", fk.name));
                }
            }
            let dropped: Vec<IndexDef> = t.indexes.iter().filter(|x| x.columns.contains(name)).cloned().collect();
            for idx in &dropped {
                btree::destroy(tx.w, idx.root)?;
            }
            t.indexes.retain(|x| !x.columns.contains(name));
            t.foreign_keys.retain(|fk| !fk.columns.contains(name));
            let rows = {
                let ctx = tx.ctx();
                all_rows(&ctx, &t)?
            };
            t.columns.remove(i);
            t.serials.remove(name);
            // drop checks that mention the column
            t.checks.retain(|c| {
                drix_sql::parse_expr(&c.expr).map(|e| !e.to_string().contains(&drix_sql::ast::quote_ident(name))).unwrap_or(false)
            });
            tx.cat.tables.insert(table.to_string(), t.clone());
            let new_rows = rows
                .into_iter()
                .map(|(id, mut r)| {
                    r.remove(i);
                    (id, r)
                })
                .collect();
            rebuild_table(tx, table, new_rows)?;
        }
    }
    tx.cat.tables.insert(t.name.clone(), t);
    Ok(QueryResult::ok("ALTER TABLE"))
}

pub fn create_index(tx: &mut Tx, ci: &CreateIndex) -> Result<QueryResult> {
    require_superuser(tx, "create indexes")?;
    valid_name("index", &ci.name)?;
    let mut t = tx.cat.table(&ci.table)?.clone();
    if tx.cat.tables.values().any(|x| x.indexes.iter().any(|i| i.name == ci.name)) {
        if ci.if_not_exists {
            return Ok(QueryResult::with_message("CREATE INDEX", format!("relation \"{}\" already exists, skipping", ci.name)));
        }
        return Err(err!(AlreadyExists, "relation \"{}\" already exists", ci.name));
    }
    for c in &ci.columns {
        t.col(c)?;
    }
    add_index(tx, &mut t, ci.name.clone(), ci.columns.clone(), ci.unique, false)?;
    tx.cat.tables.insert(t.name.clone(), t);
    Ok(QueryResult::ok("CREATE INDEX"))
}

pub fn drop_index(tx: &mut Tx, name: &str, if_exists: bool) -> Result<QueryResult> {
    require_superuser(tx, "drop indexes")?;
    let owner = tx.cat.tables.values().find(|t| t.indexes.iter().any(|i| i.name == name)).map(|t| t.name.clone());
    let Some(owner) = owner else {
        if if_exists {
            return Ok(QueryResult::with_message("DROP INDEX", format!("index \"{name}\" does not exist, skipping")));
        }
        return Err(err!(NotFound, "index \"{name}\" does not exist"));
    };
    let mut t = tx.cat.table(&owner)?.clone();
    let idx = t.indexes.iter().find(|i| i.name == name).unwrap().clone();
    if idx.primary {
        return Err(err!(Semantic, "cannot drop the primary key index \"{name}\""));
    }
    if idx.unique && tx.cat.referencing(&owner).iter().any(|(_, fk)| fk.ref_columns == idx.columns) {
        return Err(err!(Semantic, "cannot drop index \"{name}\": a foreign key depends on it"));
    }
    btree::destroy(tx.w, idx.root)?;
    t.indexes.retain(|i| i.name != name);
    tx.cat.tables.insert(owner, t);
    Ok(QueryResult::ok("DROP INDEX"))
}

pub fn create_function(tx: &mut Tx, f: &CreateFunction) -> Result<QueryResult> {
    require_superuser(tx, "create functions")?;
    valid_name("function", &f.name)?;
    if crate::eval::is_builtin(&f.name) {
        return Err(err!(AlreadyExists, "function {}() is a built-in function", f.name));
    }
    if tx.cat.functions.contains_key(&f.name) && !f.or_replace {
        return Err(err!(AlreadyExists, "function {}() already exists (use CREATE OR REPLACE)", f.name));
    }
    let mut params = Vec::new();
    for (n, t) in &f.params {
        params.push((n.clone(), type_from_name(t)?));
    }
    let returns = type_from_name(&f.returns)?;
    let body = f.body.trim().to_string();
    let q = drix_sql::parse_query(&body).map_err(|e| err!(Syntax, "in function body: {}", e.message))?;
    let def = FunctionDef {
        name: f.name.clone(),
        params,
        returns,
        body,
        volatility: match f.volatility {
            Volatility::Immutable => "immutable",
            Volatility::Stable => "stable",
            Volatility::Volatile => "volatile",
        }
        .into(),
        security_definer: f.security_definer,
        owner: tx.identity.user.clone(),
        created_at: tx.now,
    };
    // Register first (allows recursion), then validate the body binds.
    let previous = tx.cat.functions.insert(f.name.clone(), def.clone());
    let check = {
        let ctx = tx.ctx();
        let names: Vec<String> = def.params.iter().map(|(n, _)| n.clone()).collect();
        let vals: Vec<Value> = def.params.iter().map(|_| Value::Null).collect();
        let child = crate::context::Ctx { params: &vals, param_names: &names, ..ctx };
        crate::planner::plan_query(&q, &child, None).map(|_| ())
    };
    if let Err(e) = check {
        match previous {
            Some(p) => tx.cat.functions.insert(f.name.clone(), p),
            None => tx.cat.functions.remove(&f.name),
        };
        return Err(err!(Semantic, "in function body: {}", e.message));
    }
    Ok(QueryResult::ok("CREATE FUNCTION"))
}

pub fn drop_function(tx: &mut Tx, name: &str, if_exists: bool) -> Result<QueryResult> {
    require_superuser(tx, "drop functions")?;
    if tx.cat.functions.remove(name).is_none() {
        if if_exists {
            return Ok(QueryResult::with_message("DROP FUNCTION", format!("function {name}() does not exist, skipping")));
        }
        return Err(err!(NotFound, "function {name}() does not exist"));
    }
    Ok(QueryResult::ok("DROP FUNCTION"))
}

pub fn create_policy(tx: &mut Tx, p: &CreatePolicy) -> Result<QueryResult> {
    require_superuser(tx, "create policies")?;
    valid_name("policy", &p.name)?;
    let mut t = tx.cat.table(&p.table)?.clone();
    if t.policies.iter().any(|x| x.name == p.name) && !p.or_replace {
        return Err(err!(AlreadyExists, "policy \"{}\" for table \"{}\" already exists", p.name, p.table));
    }
    for r in &p.roles {
        if r != "public" && !tx.cat.roles.contains_key(r) {
            return Err(err!(NotFound, "role \"{r}\" does not exist"));
        }
    }
    if p.command == PolicyCommand::Insert && p.using.is_some() {
        return Err(err!(Semantic, "only WITH CHECK expression allowed for INSERT"));
    }
    if matches!(p.command, PolicyCommand::Select | PolicyCommand::Delete) && p.with_check.is_some() {
        return Err(err!(Semantic, "WITH CHECK cannot be applied to SELECT or DELETE"));
    }
    {
        let ctx = tx.ctx();
        let scope = Scope::for_table(&t, &t.name);
        for e in p.using.iter().chain(p.with_check.iter()) {
            bind(e, &scope, &ctx).map_err(|x| err!(Semantic, "invalid policy expression: {}", x.message))?;
        }
    }
    let def = PolicyDef {
        name: p.name.clone(),
        command: p.command.as_str().into(),
        roles: p.roles.clone(),
        using: p.using.as_ref().map(|e| e.to_string()),
        check: p.with_check.as_ref().map(|e| e.to_string()),
    };
    t.policies.retain(|x| x.name != p.name);
    t.policies.push(def);
    tx.cat.tables.insert(t.name.clone(), t);
    Ok(QueryResult::ok("CREATE POLICY"))
}

pub fn drop_policy(tx: &mut Tx, name: &str, table: &str, if_exists: bool) -> Result<QueryResult> {
    require_superuser(tx, "drop policies")?;
    let t = tx.cat.table_mut(table)?;
    let before = t.policies.len();
    t.policies.retain(|p| p.name != name);
    if t.policies.len() == before {
        if if_exists {
            return Ok(QueryResult::with_message("DROP POLICY", format!("policy \"{name}\" does not exist, skipping")));
        }
        return Err(err!(NotFound, "policy \"{name}\" for table \"{table}\" does not exist"));
    }
    Ok(QueryResult::ok("DROP POLICY"))
}

fn would_cycle(cat: &Catalog, member: &str, parent: &str) -> bool {
    cat.effective_roles(parent).iter().any(|r| r == member)
}

pub fn create_role(tx: &mut Tx, spec: &RoleSpec) -> Result<QueryResult> {
    require_superuser(tx, "create roles")?;
    valid_name("role", &spec.name)?;
    let tag = if spec.is_user { "CREATE USER" } else { "CREATE ROLE" };
    if spec.name == "public" || spec.name == "system" {
        return Err(err!(Semantic, "role name \"{}\" is reserved", spec.name));
    }
    if tx.cat.roles.contains_key(&spec.name) {
        if spec.if_not_exists {
            return Ok(QueryResult::with_message(tag, format!("role \"{}\" already exists, skipping", spec.name)));
        }
        return Err(err!(AlreadyExists, "role \"{}\" already exists", spec.name));
    }
    for r in &spec.in_roles {
        tx.cat.role(r)?;
    }
    let role = RoleDef {
        name: spec.name.clone(),
        id: uuid::Uuid::new_v4().to_string(),
        login: spec.login.unwrap_or(spec.is_user),
        superuser: spec.superuser.unwrap_or(false),
        bypass_rls: spec.bypass_rls.unwrap_or(false),
        password_hash: match &spec.password {
            Some(p) => Some(auth::hash_password(p)?),
            None => None,
        },
        member_of: spec.in_roles.clone(),
        builtin: false,
        created_at: tx.now,
    };
    tx.cat.roles.insert(spec.name.clone(), role);
    Ok(QueryResult::ok(tag))
}

pub fn alter_role(tx: &mut Tx, spec: &RoleSpec) -> Result<QueryResult> {
    let is_self = tx.identity.user == spec.name;
    let only_password = spec.superuser.is_none() && spec.bypass_rls.is_none() && spec.login.is_none() && spec.in_roles.is_empty();
    if !tx.identity.superuser && !(is_self && only_password) {
        return Err(err!(Permission, "permission denied to alter role \"{}\"", spec.name));
    }
    for r in &spec.in_roles {
        tx.cat.role(r)?;
        if would_cycle(tx.cat, &spec.name, r) {
            return Err(err!(Semantic, "role \"{}\" is a member of role \"{r}\" already (cycle)", spec.name));
        }
    }
    let hash = match &spec.password {
        Some(p) => Some(auth::hash_password(p)?),
        None => None,
    };
    let role = tx.cat.roles.get_mut(&spec.name).ok_or_else(|| err!(NotFound, "role \"{}\" does not exist", spec.name))?;
    if let Some(h) = hash {
        role.password_hash = Some(h);
    }
    if let Some(s) = spec.superuser {
        role.superuser = s;
    }
    if let Some(b) = spec.bypass_rls {
        role.bypass_rls = b;
    }
    if let Some(l) = spec.login {
        role.login = l;
    }
    for r in &spec.in_roles {
        if !role.member_of.contains(r) {
            role.member_of.push(r.clone());
        }
    }
    Ok(QueryResult::ok("ALTER ROLE"))
}

pub fn drop_role(tx: &mut Tx, name: &str, if_exists: bool) -> Result<QueryResult> {
    require_superuser(tx, "drop roles")?;
    let Some(role) = tx.cat.roles.get(name).cloned() else {
        if if_exists {
            return Ok(QueryResult::with_message("DROP ROLE", format!("role \"{name}\" does not exist, skipping")));
        }
        return Err(err!(NotFound, "role \"{name}\" does not exist"));
    };
    if role.builtin {
        return Err(err!(Semantic, "cannot drop built-in role \"{name}\""));
    }
    if tx.identity.user == name {
        return Err(err!(Semantic, "current user cannot be dropped"));
    }
    tx.cat.roles.remove(name);
    for r in tx.cat.roles.values_mut() {
        r.member_of.retain(|m| m != name);
    }
    for t in tx.cat.tables.values_mut() {
        t.grants.remove(name);
        for p in t.policies.iter_mut() {
            p.roles.retain(|r| r != name);
        }
    }
    Ok(QueryResult::ok("DROP ROLE"))
}

pub fn grant(tx: &mut Tx, g: &Grant, revoke: bool) -> Result<QueryResult> {
    require_superuser(tx, "grant privileges")?;
    for r in &g.roles {
        if r != "public" && !tx.cat.roles.contains_key(r) {
            return Err(err!(NotFound, "role \"{r}\" does not exist"));
        }
    }
    let tables: Vec<String> = if g.all_tables { tx.cat.tables.keys().cloned().collect() } else { g.tables.clone() };
    for name in &tables {
        let t = tx.cat.table_mut(name)?;
        for r in &g.roles {
            let entry = t.grants.entry(r.clone()).or_default();
            for p in &g.privileges {
                let s = p.as_str().to_string();
                if revoke {
                    entry.retain(|x| *x != s);
                } else if !entry.contains(&s) {
                    entry.push(s);
                }
            }
            if entry.is_empty() {
                t.grants.remove(r);
            }
        }
    }
    Ok(QueryResult::ok(if revoke { "REVOKE" } else { "GRANT" }))
}

pub fn grant_role(tx: &mut Tx, role: &str, users: &[String], revoke: bool) -> Result<QueryResult> {
    require_superuser(tx, "grant roles")?;
    tx.cat.role(role)?;
    for u in users {
        tx.cat.role(u)?;
        if !revoke && would_cycle(tx.cat, u, role) {
            return Err(err!(Semantic, "granting role \"{role}\" to \"{u}\" would create a cycle"));
        }
        let r = tx.cat.roles.get_mut(u).unwrap();
        if revoke {
            r.member_of.retain(|m| m != role);
        } else if !r.member_of.iter().any(|m| m == role) {
            r.member_of.push(role.to_string());
        }
    }
    Ok(QueryResult::ok(if revoke { "REVOKE" } else { "GRANT" }))
}

pub fn vacuum(tx: &mut Tx, table: Option<&str>) -> Result<QueryResult> {
    require_superuser(tx, "vacuum")?;
    let names: Vec<String> = match table {
        Some(t) => vec![tx.cat.table(t)?.name.clone()],
        None => tx.cat.tables.keys().cloned().collect(),
    };
    for n in &names {
        let rows = {
            let ctx = tx.ctx();
            all_rows(&ctx, ctx.catalog.table(n)?)?
        };
        let count = rows.len() as u64;
        rebuild_table(tx, n, rows)?;
        tx.cat.table_mut(n)?.row_count = count;
    }
    Ok(QueryResult::with_message("VACUUM", format!("rebuilt {} table(s)", names.len())))
}

pub fn show_tables(tx_cat: &Catalog, identity: &crate::context::Identity) -> QueryResult {
    let columns = vec![
        ColumnInfo { name: "table_name".into(), ty: Some(DataType::Text), table: None },
        ColumnInfo { name: "columns".into(), ty: Some(DataType::BigInt), table: None },
        ColumnInfo { name: "rows".into(), ty: Some(DataType::BigInt), table: None },
        ColumnInfo { name: "rls".into(), ty: Some(DataType::Bool), table: None },
    ];
    let rows = tx_cat
        .tables
        .values()
        .filter(|t| identity.superuser || identity.roles.iter().chain(std::iter::once(&"public".to_string())).any(|r| t.grants.contains_key(r)))
        .map(|t| {
            vec![
                Value::Text(t.name.clone()),
                Value::Int(t.columns.len() as i64),
                Value::Int(t.row_count as i64),
                Value::Bool(t.rls_enabled),
            ]
        })
        .collect();
    QueryResult::Rows { columns, rows }
}
