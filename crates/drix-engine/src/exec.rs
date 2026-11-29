//! Plan executor.

use crate::context::{Ctx, Env, NodeStats, EMPTY_ROW};
use crate::eval::{binary, eval, eval_bool};
use crate::plan::*;
use drix_core::encoding::{decode_row, decode_rowid, encode_key, encode_rowid, rowid_from_index_key, KEY_MAX_BYTE};
use drix_core::{err, Decimal, Result, Row, Value};
use drix_sql::ast::BinaryOp;
use drix_storage::btree;
use serde::Serialize;
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::time::Instant;

pub fn run(plan: &Plan, ctx: &Ctx, outer: Option<&Env>) -> Result<Vec<Row>> {
    let analyzing = ctx.shared.analyze.borrow().is_some();
    if !analyzing {
        return run_node(plan, ctx, outer);
    }
    let start = Instant::now();
    let rows = run_node(plan, ctx, outer)?;
    let elapsed = start.elapsed().as_nanos();
    if let Some(map) = ctx.shared.analyze.borrow_mut().as_mut() {
        let s = map.entry(plan as *const Plan as usize).or_default();
        s.rows += rows.len() as u64;
        s.loops += 1;
        s.nanos += elapsed;
    }
    Ok(rows)
}

fn decode_table_row(bytes: &[u8], ncols: usize) -> Result<Row> {
    let mut row = decode_row(bytes)?;
    row.resize(ncols, Value::Null);
    Ok(row)
}

fn key_upper(mut k: Vec<u8>) -> Vec<u8> {
    k.extend_from_slice(&[KEY_MAX_BYTE; 9]);
    k
}

fn run_node(plan: &Plan, ctx: &Ctx, outer: Option<&Env>) -> Result<Vec<Row>> {
    match plan {
        Plan::Scan { table, filter, with_rowid, limit } => {
            let t = ctx.catalog.table(table)?;
            let ncols = t.columns.len();
            let mut out = Vec::new();
            let mut cur = btree::Cursor::seek(ctx.pages, t.root, None, None)?;
            let mut scanned = 0u64;
            while let Some((k, v)) = cur.next(ctx.pages)? {
                scanned += 1;
                let mut row = decode_table_row(&v, ncols)?;
                if *with_rowid {
                    row.push(Value::Int(decode_rowid(&k)?));
                }
                if let Some(f) = filter {
                    if !eval_bool(f, &Env::new(&row, outer), ctx)? {
                        continue;
                    }
                }
                out.push(row);
                if limit.is_some_and(|l| out.len() >= l) {
                    break;
                }
            }
            ctx.shared.rows_scanned.set(ctx.shared.rows_scanned.get() + scanned);
            Ok(out)
        }
        Plan::IndexScan { table, index, range, filter, with_rowid, limit } => {
            let t = ctx.catalog.table(table)?;
            let idx = t
                .indexes
                .iter()
                .find(|i| &i.name == index)
                .ok_or_else(|| err!(Internal, "index {index} vanished"))?;
            let types: Vec<_> = idx.columns.iter().map(|c| t.col(c).map(|i| t.columns[i].ty)).collect::<Result<_>>()?;
            let env = Env::new(EMPTY_ROW, outer);
            // Evaluate probe values, cast to the column type. Returns None if no row can match.
            let probe = |e: &BExpr, pos: usize| -> Result<Option<(Value, bool)>> {
                let v = eval(e, &env, ctx)?;
                if v.is_null() {
                    return Ok(None);
                }
                let c = v.cast_to(types[pos])?;
                let exact = c.sql_cmp(&v)? == Some(Ordering::Equal);
                Ok(Some((c, exact)))
            };
            let mut bounds: Vec<(Vec<u8>, Option<Vec<u8>>)> = Vec::new();
            match range {
                IndexRange::Eq(vals) => {
                    let mut key = Vec::new();
                    let mut ok = true;
                    for (i, e) in vals.iter().enumerate() {
                        match probe(e, i)? {
                            Some((v, true)) => drix_core::encoding::encode_key_value(&mut key, &v),
                            _ => {
                                ok = false;
                                break;
                            }
                        }
                    }
                    if ok {
                        bounds.push((key.clone(), Some(key_upper(key))));
                    }
                }
                IndexRange::In(list) => {
                    let mut keys = Vec::new();
                    for e in list {
                        if let Some((v, true)) = probe(e, 0)? {
                            keys.push(encode_key(&[v]));
                        }
                    }
                    keys.sort();
                    keys.dedup();
                    for k in keys {
                        bounds.push((k.clone(), Some(key_upper(k))));
                    }
                }
                IndexRange::Range { lower, upper } => {
                    let mut lo = vec![0x01u8]; // skip NULLs
                    let mut hi = None;
                    let mut empty = false;
                    if let Some((e, incl)) = lower {
                        match probe(e, 0)? {
                            None => empty = true,
                            Some((v, exact)) => {
                                if exact {
                                    let k = encode_key(&[v]);
                                    lo = if *incl { k } else { key_upper(k) };
                                }
                            }
                        }
                    }
                    if let Some((e, incl)) = upper {
                        match probe(e, 0)? {
                            None => empty = true,
                            Some((v, exact)) => {
                                if exact {
                                    let k = encode_key(&[v]);
                                    hi = Some(if *incl { key_upper(k) } else { k });
                                }
                            }
                        }
                    }
                    if !empty {
                        bounds.push((lo, hi));
                    }
                }
            }
            let ncols = t.columns.len();
            let mut out = Vec::new();
            let mut scanned = 0u64;
            'outer: for (lo, hi) in bounds {
                let mut cur = btree::Cursor::seek(ctx.pages, idx.root, Some(&lo), hi)?;
                while let Some(key) = cur.next_key(ctx.pages)? {
                    scanned += 1;
                    let rowid = rowid_from_index_key(&key)?;
                    let Some(bytes) = btree::get(ctx.pages, t.root, &encode_rowid(rowid))? else {
                        return Err(err!(Corrupt, "index {index} points to missing row {rowid}"));
                    };
                    let mut row = decode_table_row(&bytes, ncols)?;
                    if *with_rowid {
                        row.push(Value::Int(rowid));
                    }
                    if let Some(f) = filter {
                        if !eval_bool(f, &Env::new(&row, outer), ctx)? {
                            continue;
                        }
                    }
                    out.push(row);
                    if limit.is_some_and(|l| out.len() >= l) {
                        break 'outer;
                    }
                }
            }
            ctx.shared.rows_scanned.set(ctx.shared.rows_scanned.get() + scanned);
            Ok(out)
        }
        Plan::Values { rows } => {
            let env = Env::new(EMPTY_ROW, outer);
            rows.iter().map(|r| r.iter().map(|e| eval(e, &env, ctx)).collect()).collect()
        }
        Plan::Filter { input, pred } => {
            let rows = run(input, ctx, outer)?;
            let mut out = Vec::with_capacity(rows.len());
            for r in rows {
                if eval_bool(pred, &Env::new(&r, outer), ctx)? {
                    out.push(r);
                }
            }
            Ok(out)
        }
        Plan::Project { input, exprs } => {
            let rows = run(input, ctx, outer)?;
            let mut out = Vec::with_capacity(rows.len());
            for r in rows {
                let env = Env::new(&r, outer);
                let mut o = Vec::with_capacity(exprs.len());
                for e in exprs {
                    o.push(match e {
                        BExpr::Col(i) => r[*i].clone(),
                        e => eval(e, &env, ctx)?,
                    });
                }
                out.push(o);
            }
            Ok(out)
        }
        Plan::Join { left, right, kind, on, keys, right_width, .. } => {
            let lrows = run(left, ctx, outer)?;
            let rrows = run(right, ctx, outer)?;
            let mut out = Vec::new();
            let hash: Option<HashMap<Vec<u8>, Vec<usize>>> = if keys.is_empty() {
                None
            } else {
                let mut m: HashMap<Vec<u8>, Vec<usize>> = HashMap::with_capacity(rrows.len());
                for (i, r) in rrows.iter().enumerate() {
                    let env = Env::new(r, outer);
                    let mut kv = Vec::with_capacity(keys.len());
                    for (_, rk) in keys {
                        kv.push(eval(rk, &env, ctx)?);
                    }
                    if kv.iter().any(|v| v.is_null()) {
                        continue;
                    }
                    m.entry(encode_key(&kv)).or_default().push(i);
                }
                Some(m)
            };
            let all: Vec<usize> = (0..rrows.len()).collect();
            for l in &lrows {
                let candidates: &[usize] = match &hash {
                    None => &all,
                    Some(m) => {
                        let env = Env::new(l, outer);
                        let mut kv = Vec::with_capacity(keys.len());
                        for (lk, _) in keys {
                            kv.push(eval(lk, &env, ctx)?);
                        }
                        if kv.iter().any(|v| v.is_null()) {
                            &[]
                        } else {
                            m.get(&encode_key(&kv)).map(|v| v.as_slice()).unwrap_or(&[])
                        }
                    }
                };
                let mut matched = false;
                for &ri in candidates {
                    let mut combined = Vec::with_capacity(l.len() + right_width);
                    combined.extend_from_slice(l);
                    combined.extend_from_slice(&rrows[ri]);
                    if let Some(on) = on {
                        if !eval_bool(on, &Env::new(&combined, outer), ctx)? {
                            continue;
                        }
                    }
                    matched = true;
                    out.push(combined);
                }
                if !matched && *kind == JoinType::Left {
                    let mut combined = l.clone();
                    combined.resize(l.len() + right_width, Value::Null);
                    out.push(combined);
                }
            }
            Ok(out)
        }
        Plan::Aggregate { input, group, aggs } => {
            let rows = run(input, ctx, outer)?;
            let mut groups: Vec<(Row, Vec<AggState>)> = Vec::new();
            let mut index: HashMap<Vec<u8>, usize> = HashMap::new();
            for r in &rows {
                let env = Env::new(r, outer);
                let mut gv = Vec::with_capacity(group.len());
                for g in group {
                    gv.push(eval(g, &env, ctx)?);
                }
                let key = encode_key(&gv);
                let gi = match index.get(&key) {
                    Some(&i) => i,
                    None => {
                        groups.push((gv, aggs.iter().map(AggState::new).collect()));
                        index.insert(key, groups.len() - 1);
                        groups.len() - 1
                    }
                };
                for (state, call) in groups[gi].1.iter_mut().zip(aggs) {
                    state.update(call, &env, ctx)?;
                }
            }
            if groups.is_empty() && group.is_empty() {
                groups.push((Vec::new(), aggs.iter().map(AggState::new).collect()));
            }
            let mut out = Vec::with_capacity(groups.len());
            for (mut gv, states) in groups {
                for s in states {
                    gv.push(s.finish()?);
                }
                out.push(gv);
            }
            Ok(out)
        }
        Plan::Sort { input, keys } => {
            let rows = run(input, ctx, outer)?;
            let mut keyed: Vec<(Vec<Value>, Row)> = Vec::with_capacity(rows.len());
            for r in rows {
                let env = Env::new(&r, outer);
                let mut kv = Vec::with_capacity(keys.len());
                for k in keys {
                    kv.push(match &k.expr {
                        BExpr::Col(i) => r[*i].clone(),
                        e => eval(e, &env, ctx)?,
                    });
                }
                keyed.push((kv, r));
            }
            keyed.sort_by(|(a, _), (b, _)| {
                for (i, k) in keys.iter().enumerate() {
                    let (x, y) = (&a[i], &b[i]);
                    let ord = match (x.is_null(), y.is_null()) {
                        (true, true) => Ordering::Equal,
                        (true, false) => if k.nulls_first { Ordering::Less } else { Ordering::Greater },
                        (false, true) => if k.nulls_first { Ordering::Greater } else { Ordering::Less },
                        _ => {
                            let o = x.total_cmp(y);
                            if k.desc { o.reverse() } else { o }
                        }
                    };
                    if ord != Ordering::Equal {
                        return ord;
                    }
                }
                Ordering::Equal
            });
            Ok(keyed.into_iter().map(|(_, r)| r).collect())
        }
        Plan::Limit { input, limit, offset } => {
            let env = Env::new(EMPTY_ROW, outer);
            let to_n = |e: &Option<BExpr>, what: &str| -> Result<Option<usize>> {
                match e {
                    None => Ok(None),
                    Some(e) => match eval(e, &env, ctx)?.as_i64()? {
                        None => Ok(None),
                        Some(n) if n < 0 => Err(err!(Semantic, "{what} must not be negative")),
                        Some(n) => Ok(Some(n as usize)),
                    },
                }
            };
            let l = to_n(limit, "LIMIT")?;
            let o = to_n(offset, "OFFSET")?.unwrap_or(0);
            let rows = run(input, ctx, outer)?;
            Ok(rows.into_iter().skip(o).take(l.unwrap_or(usize::MAX)).collect())
        }
        Plan::Distinct { input } => {
            let rows = run(input, ctx, outer)?;
            let mut seen = HashSet::new();
            Ok(rows.into_iter().filter(|r| seen.insert(encode_key(r))).collect())
        }
    }
}

// ---------- aggregates ----------

enum AggState {
    Count(i64),
    Sum(Option<Value>),
    Avg(Option<Value>, i64),
    Min(Option<Value>),
    Max(Option<Value>),
    Str(Option<String>),
    Json(Vec<serde_json::Value>),
    Bool(Option<bool>, bool),
    Distinct(Box<AggState>, HashSet<Vec<u8>>),
}

impl AggState {
    fn new(call: &AggCall) -> AggState {
        let base = match call.func {
            AggFunc::CountStar | AggFunc::Count => AggState::Count(0),
            AggFunc::Sum => AggState::Sum(None),
            AggFunc::Avg => AggState::Avg(None, 0),
            AggFunc::Min => AggState::Min(None),
            AggFunc::Max => AggState::Max(None),
            AggFunc::StringAgg => AggState::Str(None),
            AggFunc::JsonAgg => AggState::Json(Vec::new()),
            AggFunc::BoolAnd => AggState::Bool(None, true),
            AggFunc::BoolOr => AggState::Bool(None, false),
        };
        if call.distinct {
            AggState::Distinct(Box::new(base), HashSet::new())
        } else {
            base
        }
    }

    fn update(&mut self, call: &AggCall, env: &Env, ctx: &Ctx) -> Result<()> {
        if call.func == AggFunc::CountStar {
            if let AggState::Count(n) = self {
                *n += 1;
            }
            return Ok(());
        }
        let v = eval(call.arg.as_ref().unwrap(), env, ctx)?;
        if let AggState::Distinct(inner, seen) = self {
            if !v.is_null() && !seen.insert(encode_key(std::slice::from_ref(&v))) {
                return Ok(());
            }
            return inner.apply(v, call, env, ctx);
        }
        self.apply(v, call, env, ctx)
    }

    fn apply(&mut self, v: Value, call: &AggCall, env: &Env, ctx: &Ctx) -> Result<()> {
        if let AggState::Json(items) = self {
            items.push(v.to_json());
            return Ok(());
        }
        if v.is_null() {
            return Ok(());
        }
        match self {
            AggState::Count(n) => *n += 1,
            AggState::Sum(s) => {
                *s = Some(match s.take() {
                    None => v,
                    Some(acc) => binary(BinaryOp::Add, acc, v)?,
                })
            }
            AggState::Avg(s, n) => {
                *n += 1;
                *s = Some(match s.take() {
                    None => v,
                    Some(acc) => binary(BinaryOp::Add, acc, v)?,
                })
            }
            AggState::Min(m) => {
                if m.as_ref().is_none_or(|cur| v.sql_cmp(cur).ok().flatten() == Some(Ordering::Less)) {
                    *m = Some(v);
                }
            }
            AggState::Max(m) => {
                if m.as_ref().is_none_or(|cur| v.sql_cmp(cur).ok().flatten() == Some(Ordering::Greater)) {
                    *m = Some(v);
                }
            }
            AggState::Str(s) => {
                let sep = match &call.extra {
                    Some(e) => eval(e, env, ctx)?.to_text(),
                    None => ",".into(),
                };
                match s {
                    None => *s = Some(v.to_text()),
                    Some(acc) => {
                        acc.push_str(&sep);
                        acc.push_str(&v.to_text());
                    }
                }
            }
            AggState::Bool(b, is_and) => {
                let x = v.as_bool()?.unwrap_or(false);
                *b = Some(match b {
                    None => x,
                    Some(cur) => if *is_and { *cur && x } else { *cur || x },
                });
            }
            AggState::Json(_) | AggState::Distinct(..) => unreachable!(),
        }
        Ok(())
    }

    fn finish(self) -> Result<Value> {
        Ok(match self {
            AggState::Count(n) => Value::Int(n),
            AggState::Sum(s) | AggState::Min(s) | AggState::Max(s) => s.unwrap_or(Value::Null),
            AggState::Avg(None, _) => Value::Null,
            AggState::Avg(Some(s), n) => match s {
                Value::Float(f) => Value::Float(f / n as f64),
                Value::Int(i) => Value::Decimal(
                    (Decimal::from(i) / Decimal::from(n)).round_dp(16).normalize(),
                ),
                Value::Decimal(d) => Value::Decimal((d / Decimal::from(n)).round_dp(16).normalize()),
                other => return Err(err!(Type, "cannot average {}", other.type_label())),
            },
            AggState::Str(s) => s.map(Value::Text).unwrap_or(Value::Null),
            AggState::Json(items) => {
                if items.is_empty() {
                    Value::Null
                } else {
                    Value::Json(serde_json::Value::Array(items))
                }
            }
            AggState::Bool(b, _) => b.map(Value::Bool).unwrap_or(Value::Null),
            AggState::Distinct(inner, _) => inner.finish()?,
        })
    }
}

// ---------- EXPLAIN ----------

#[derive(Debug, Clone, Serialize)]
pub struct ExplainNode {
    pub op: String,
    pub detail: Vec<String>,
    pub children: Vec<ExplainNode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub actual: Option<NodeStats>,
}

fn fmt_expr(e: &BExpr, names: &[String]) -> String {
    let n = |i: usize| names.get(i).cloned().unwrap_or_else(|| format!("${}", i + 1));
    let f = |x: &BExpr| fmt_expr(x, names);
    match e {
        BExpr::Lit(v) => match v {
            Value::Text(s) => format!("'{}'", s.replace('\'', "''")),
            Value::Null => "NULL".into(),
            other => other.to_text(),
        },
        BExpr::Col(i) => n(*i),
        BExpr::Outer(l, i) => format!("outer{}.${}", l, i + 1),
        BExpr::Param(i) => format!("${i}"),
        BExpr::Neg(x) => format!("-{}", f(x)),
        BExpr::Not(x) => format!("NOT {}", f(x)),
        BExpr::Bin(op, l, r) => format!("({} {} {})", f(l), op.symbol(), f(r)),
        BExpr::IsNull(x, neg) => format!("{} IS {}NULL", f(x), if *neg { "NOT " } else { "" }),
        BExpr::IsDistinct(l, r) => format!("{} IS DISTINCT FROM {}", f(l), f(r)),
        BExpr::InList(x, l, neg) => format!(
            "{} {}IN ({})",
            f(x),
            if *neg { "NOT " } else { "" },
            l.iter().map(f).collect::<Vec<_>>().join(", ")
        ),
        BExpr::InSub(x, _, neg) => format!("{} {}IN (subquery)", f(x), if *neg { "NOT " } else { "" }),
        BExpr::Exists(_, neg) => format!("{}EXISTS (subquery)", if *neg { "NOT " } else { "" }),
        BExpr::ScalarSub(_) => "(subquery)".into(),
        BExpr::Between(x, a, b, neg) => format!("{} {}BETWEEN {} AND {}", f(x), if *neg { "NOT " } else { "" }, f(a), f(b)),
        BExpr::Like { expr, pattern, negated, ci } => format!(
            "{} {}{} {}",
            f(expr),
            if *negated { "NOT " } else { "" },
            if *ci { "ILIKE" } else { "LIKE" },
            f(pattern)
        ),
        BExpr::Case { .. } => "CASE ... END".into(),
        BExpr::Cast(x, t) => format!("{}::{}", f(x), t),
        BExpr::Func(name, args) | BExpr::UserFunc(name, args) => {
            format!("{name}({})", args.iter().map(f).collect::<Vec<_>>().join(", "))
        }
        BExpr::Default => "DEFAULT".into(),
    }
}

fn subplans(e: &BExpr, out: &mut Vec<(String, Plan)>) {
    let mut found = Vec::new();
    e.walk(&mut |x| match x {
        BExpr::InSub(_, s, _) | BExpr::Exists(s, _) | BExpr::ScalarSub(s) => {
            found.push((if s.correlated { "SubPlan (correlated)" } else { "SubPlan (cached)" }.to_string(), s.plan.clone()))
        }
        _ => {}
    });
    out.extend(found);
}

pub fn explain(plan: &Plan, ctx: &Ctx) -> ExplainNode {
    let stats = ctx.shared.analyze.borrow().as_ref().and_then(|m| m.get(&(plan as *const Plan as usize)).cloned());
    let table_names = |t: &str| -> Vec<String> {
        ctx.catalog.tables.get(t).map(|d| d.columns.iter().map(|c| c.name.clone()).collect()).unwrap_or_default()
    };
    let mut subs: Vec<(String, Plan)> = Vec::new();
    let (op, mut detail, mut children): (String, Vec<String>, Vec<ExplainNode>) = match plan {
        Plan::Scan { table, filter, limit, .. } => {
            let names = table_names(table);
            let mut d = Vec::new();
            if let Some(f) = filter {
                d.push(format!("Filter: {}", fmt_expr(f, &names)));
                subplans(f, &mut subs);
            }
            if let Some(l) = limit {
                d.push(format!("Stops after {l} rows"));
            }
            (format!("Seq Scan on {table}"), d, vec![])
        }
        Plan::IndexScan { table, index, range, filter, limit, .. } => {
            let names = table_names(table);
            let idx_cols: Vec<String> = ctx
                .catalog
                .tables
                .get(table)
                .and_then(|t| t.indexes.iter().find(|i| &i.name == index))
                .map(|i| i.columns.clone())
                .unwrap_or_default();
            let none: Vec<String> = Vec::new();
            let mut d = vec![match range {
                IndexRange::Eq(v) => format!(
                    "Index Cond: {}",
                    v.iter()
                        .enumerate()
                        .map(|(i, e)| format!("{} = {}", idx_cols.get(i).cloned().unwrap_or_default(), fmt_expr(e, &none)))
                        .collect::<Vec<_>>()
                        .join(" AND ")
                ),
                IndexRange::In(v) => format!(
                    "Index Cond: {} IN ({})",
                    idx_cols.first().cloned().unwrap_or_default(),
                    v.iter().map(|e| fmt_expr(e, &none)).collect::<Vec<_>>().join(", ")
                ),
                IndexRange::Range { lower, upper } => {
                    let c = idx_cols.first().cloned().unwrap_or_default();
                    let mut parts = Vec::new();
                    if let Some((e, incl)) = lower {
                        parts.push(format!("{c} {} {}", if *incl { ">=" } else { ">" }, fmt_expr(e, &none)));
                    }
                    if let Some((e, incl)) = upper {
                        parts.push(format!("{c} {} {}", if *incl { "<=" } else { "<" }, fmt_expr(e, &none)));
                    }
                    format!("Index Cond: {}", parts.join(" AND "))
                }
            }];
            if let Some(f) = filter {
                d.push(format!("Filter: {}", fmt_expr(f, &names)));
                subplans(f, &mut subs);
            }
            if let Some(l) = limit {
                d.push(format!("Stops after {l} rows"));
            }
            (format!("Index Scan using {index} on {table}"), d, vec![])
        }
        Plan::Values { rows } => ("Result".into(), if rows.len() > 1 { vec![format!("{} rows", rows.len())] } else { vec![] }, vec![]),
        Plan::Filter { input, pred } => {
            subplans(pred, &mut subs);
            ("Filter".into(), vec![format!("Cond: {}", fmt_expr(pred, &[]))], vec![explain(input, ctx)])
        }
        Plan::Project { input, exprs } => {
            for e in exprs {
                subplans(e, &mut subs);
            }
            let child = explain(input, ctx);
            // keep trivial projections out of the tree
            if exprs.iter().all(|e| matches!(e, BExpr::Col(_))) && subs.is_empty() && stats.is_none() {
                return child;
            }
            ("Project".into(), vec![format!("Output: {}", exprs.iter().map(|e| fmt_expr(e, &[])).collect::<Vec<_>>().join(", "))], vec![child])
        }
        Plan::Join { left, right, kind, on, keys, .. } => {
            let kind_s = if *kind == JoinType::Left { "Left" } else { "Inner" };
            let mut d = Vec::new();
            let op = if keys.is_empty() {
                format!("Nested Loop {kind_s} Join")
            } else {
                d.push(format!(
                    "Hash Cond: {}",
                    keys.iter().map(|(l, r)| format!("{} = {}", fmt_expr(l, &[]), fmt_expr(r, &[]))).collect::<Vec<_>>().join(" AND ")
                ));
                format!("Hash {kind_s} Join")
            };
            if let Some(on) = on {
                d.push(format!("Join Filter: {}", fmt_expr(on, &[])));
            }
            (op, d, vec![explain(left, ctx), explain(right, ctx)])
        }
        Plan::Aggregate { input, group, aggs } => {
            let mut d = Vec::new();
            if !group.is_empty() {
                d.push(format!("Group Key: {}", group.iter().map(|e| fmt_expr(e, &[])).collect::<Vec<_>>().join(", ")));
            }
            d.push(format!(
                "Aggregates: {}",
                aggs.iter()
                    .map(|a| if a.func == AggFunc::CountStar { "count(*)".to_string() } else { format!("{}(…)", a.func.name()) })
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
            (if group.is_empty() { "Aggregate".into() } else { "Hash Aggregate".into() }, d, vec![explain(input, ctx)])
        }
        Plan::Sort { input, keys } => (
            "Sort".into(),
            vec![format!(
                "Sort Key: {}",
                keys.iter().map(|k| format!("{}{}", fmt_expr(&k.expr, &[]), if k.desc { " DESC" } else { "" })).collect::<Vec<_>>().join(", ")
            )],
            vec![explain(input, ctx)],
        ),
        Plan::Limit { input, .. } => ("Limit".into(), vec![], vec![explain(input, ctx)]),
        Plan::Distinct { input } => ("Unique".into(), vec![], vec![explain(input, ctx)]),
    };
    for (label, p) in &subs {
        let mut n = explain(p, ctx);
        n.detail.insert(0, label.clone());
        children.push(n);
    }
    if subs.is_empty() {
        detail.retain(|d| !d.is_empty());
    }
    ExplainNode { op, detail, children, actual: stats }
}

pub fn explain_text(n: &ExplainNode) -> String {
    fn rec(n: &ExplainNode, depth: usize, out: &mut String) {
        let pad = "  ".repeat(depth);
        let arrow = if depth == 0 { "" } else { "-> " };
        out.push_str(&format!("{pad}{arrow}{}", n.op));
        if let Some(a) = &n.actual {
            out.push_str(&format!(
                "  (actual time={:.3} ms rows={} loops={})",
                a.nanos as f64 / 1e6 / a.loops.max(1) as f64,
                a.rows / a.loops.max(1),
                a.loops
            ));
        }
        out.push('\n');
        for d in &n.detail {
            out.push_str(&format!("{pad}     {d}\n"));
        }
        for c in &n.children {
            rec(c, depth + 1, out);
        }
    }
    let mut s = String::new();
    rec(n, 0, &mut s);
    s
}
