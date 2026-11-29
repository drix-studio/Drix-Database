//! Query planner: binds names, pushes predicates down, chooses indexes and join
//! strategies, plans aggregation and injects row-level-security predicates.

use crate::catalog::TableDef;
use crate::context::Ctx;
use crate::eval::is_builtin;
use crate::plan::*;
use drix_core::{err, DataType, Decimal, Result, Value};
use drix_sql::ast::*;
use std::cell::Cell;

const AGG_PLACEHOLDER: usize = 1_000_000;

#[derive(Debug, Clone)]
pub struct ScopeCol {
    pub table: Option<String>,
    pub name: String,
    pub ty: Option<DataType>,
}

pub struct Scope<'p> {
    pub cols: Vec<ScopeCol>,
    pub parent: Option<&'p Scope<'p>>,
    pub correlated: Cell<bool>,
}

impl<'p> Scope<'p> {
    pub fn new(cols: Vec<ScopeCol>, parent: Option<&'p Scope<'p>>) -> Self {
        Scope { cols, parent, correlated: Cell::new(false) }
    }

    pub fn empty() -> Scope<'static> {
        Scope { cols: Vec::new(), parent: None, correlated: Cell::new(false) }
    }

    pub fn for_table(t: &TableDef, alias: &str) -> Scope<'static> {
        Scope::new(
            t.columns
                .iter()
                .map(|c| ScopeCol { table: Some(alias.to_string()), name: c.name.clone(), ty: Some(c.ty) })
                .collect(),
            None,
        )
    }
}

// ---------- privileges & RLS ----------

pub fn has_privilege(ctx: &Ctx, t: &TableDef, p: Privilege) -> bool {
    ctx.identity.superuser || ctx.identity.roles.iter().any(|r| t.has_grant(r, p)) || t.has_grant("public", p)
}

pub fn check_privilege(ctx: &Ctx, t: &TableDef, p: Privilege) -> Result<()> {
    if has_privilege(ctx, t, p) {
        Ok(())
    } else {
        Err(err!(Permission, "permission denied for table {} ({} privilege required)", t.name, p.as_str()))
    }
}

pub fn rls_applies(ctx: &Ctx, t: &TableDef) -> bool {
    t.rls_enabled && !ctx.identity.skips_rls()
}

/// Combined RLS predicate for a command, bound against the table's own columns.
/// `want_check` selects WITH CHECK expressions (falling back to USING).
pub fn rls_predicate(ctx: &Ctx, t: &TableDef, command: PolicyCommand, want_check: bool) -> Result<Option<BExpr>> {
    if !rls_applies(ctx, t) {
        return Ok(None);
    }
    if ctx.shared.rls_stack.borrow().contains(&t.name) {
        return Err(err!(Semantic, "infinite recursion detected in policy for relation \"{}\"", t.name));
    }
    ctx.shared.rls_stack.borrow_mut().push(t.name.clone());
    let result = (|| {
        let scope = Scope::for_table(t, &t.name);
        let mut preds = Vec::new();
        for p in &t.policies {
            if p.command != "ALL" && p.command != command.as_str() {
                continue;
            }
            if !p.roles.iter().any(|r| ctx.identity.has_role(r)) {
                continue;
            }
            let src = if want_check { p.check.as_ref().or(p.using.as_ref()) } else { p.using.as_ref() };
            let e = match src {
                Some(s) => drix_sql::parse_expr(s)?,
                None => Expr::Literal(Literal::Bool(true)),
            };
            preds.push(bind(&e, &scope, ctx).map_err(|e| err!(Semantic, "in policy \"{}\": {}", p.name, e.message))?);
        }
        let mut acc: Option<BExpr> = None;
        for p in preds {
            acc = Some(match acc {
                None => p,
                Some(a) => a.or(p),
            });
        }
        Ok(Some(acc.unwrap_or(BExpr::Lit(Value::Bool(false)))))
    })();
    ctx.shared.rls_stack.borrow_mut().pop();
    result
}

// ---------- expression binding ----------

fn resolve_column(table: Option<&str>, name: &str, scope: &Scope, ctx: &Ctx) -> Result<BExpr> {
    let mut level = 0usize;
    let mut cur = Some(scope);
    let mut climbed: Vec<&Scope> = Vec::new();
    while let Some(sc) = cur {
        let mut found: Option<usize> = None;
        for (i, c) in sc.cols.iter().enumerate() {
            if c.name == name && table.is_none_or(|t| c.table.as_deref() == Some(t)) {
                if found.is_some() {
                    return Err(err!(Semantic, "column reference \"{name}\" is ambiguous; qualify it with a table name"));
                }
                found = Some(i);
            }
        }
        if let Some(i) = found {
            if level == 0 {
                return Ok(BExpr::Col(i));
            }
            for s in &climbed {
                s.correlated.set(true);
            }
            return Ok(BExpr::Outer(level - 1, i));
        }
        climbed.push(sc);
        cur = sc.parent;
        level += 1;
    }
    if table.is_none() {
        if let Some(p) = ctx.param_names.iter().position(|n| n == name) {
            return Ok(BExpr::Param(p + 1));
        }
    }
    match table {
        Some(t) => {
            let mut any = Some(scope);
            while let Some(s) = any {
                if s.cols.iter().any(|c| c.table.as_deref() == Some(t)) {
                    return Err(err!(Semantic, "column {t}.{name} does not exist"));
                }
                any = s.parent;
            }
            Err(err!(Semantic, "missing FROM-clause entry for table \"{t}\""))
        }
        None => Err(err!(Semantic, "column \"{name}\" does not exist")),
    }
}

pub fn bind_literal(l: &Literal) -> Result<Value> {
    Ok(match l {
        Literal::Null => Value::Null,
        Literal::Bool(b) => Value::Bool(*b),
        Literal::String(s) => Value::Text(s.clone()),
        Literal::Number(n) => {
            if !n.contains(['.', 'e', 'E']) {
                match n.parse::<i64>() {
                    Ok(i) => Value::Int(i),
                    Err(_) => Value::Decimal(n.parse::<Decimal>().map_err(|_| err!(Type, "number out of range: {n}"))?),
                }
            } else if !n.contains(['e', 'E']) {
                match n.parse::<Decimal>() {
                    Ok(d) => Value::Decimal(d),
                    Err(_) => Value::Float(n.parse().map_err(|_| err!(Type, "invalid number {n}"))?),
                }
            } else {
                Value::Float(n.parse().map_err(|_| err!(Type, "invalid number {n}"))?)
            }
        }
    })
}

pub fn type_from_name(t: &TypeName) -> Result<DataType> {
    match DataType::from_sql_name(&t.name) {
        Some((ty, false)) => Ok(ty),
        Some((_, true)) => Err(err!(Semantic, "SERIAL can only be used as a column type")),
        None => Err(err!(Semantic, "type \"{}\" does not exist", t.name)),
    }
}

fn subplan(q: &Query, scope: &Scope, ctx: &Ctx) -> Result<Box<SubPlan>> {
    let (planned, correlated) = plan_query_inner(q, ctx, Some(scope))?;
    // Inside a function body the sub-query may depend on the parameters, which differ
    // between calls of the same cached plan, so its result must not be cached.
    let correlated = correlated || !ctx.param_names.is_empty();
    Ok(Box::new(SubPlan { plan: planned.plan, correlated, cache: SubCache::default() }))
}

/// Bind an expression against a scope. Aggregates are rejected here.
pub fn bind(e: &Expr, scope: &Scope, ctx: &Ctx) -> Result<BExpr> {
    let b = |x: &Expr| -> Result<Box<BExpr>> { Ok(Box::new(bind(x, scope, ctx)?)) };
    Ok(match e {
        Expr::Literal(l) => BExpr::Lit(bind_literal(l)?),
        Expr::Column { table, name } => resolve_column(table.as_deref(), name, scope, ctx)?,
        Expr::Param(i) => BExpr::Param(*i),
        Expr::Unary { op: UnaryOp::Neg, expr } => BExpr::Neg(b(expr)?),
        Expr::Unary { op: UnaryOp::Not, expr } => BExpr::Not(b(expr)?),
        Expr::Binary { op, left, right } => BExpr::Bin(*op, b(left)?, b(right)?),
        Expr::IsNull { expr, negated } => BExpr::IsNull(b(expr)?, *negated),
        Expr::InList { expr, list, negated } => {
            let mut items = Vec::with_capacity(list.len());
            for x in list {
                items.push(bind(x, scope, ctx)?);
            }
            BExpr::InList(b(expr)?, items, *negated)
        }
        Expr::InSubquery { expr, query, negated } => {
            let sp = subplan(query, scope, ctx)?;
            BExpr::InSub(b(expr)?, sp, *negated)
        }
        Expr::Exists { query, negated } => BExpr::Exists(subplan(query, scope, ctx)?, *negated),
        Expr::Subquery(q) => BExpr::ScalarSub(subplan(q, scope, ctx)?),
        Expr::Between { expr, low, high, negated } => BExpr::Between(b(expr)?, b(low)?, b(high)?, *negated),
        Expr::Like { expr, pattern, negated, case_insensitive } => {
            BExpr::Like { expr: b(expr)?, pattern: b(pattern)?, negated: *negated, ci: *case_insensitive }
        }
        Expr::Case { operand, whens, else_ } => BExpr::Case {
            operand: match operand {
                Some(o) => Some(b(o)?),
                None => None,
            },
            whens: whens
                .iter()
                .map(|(w, t)| Ok((bind(w, scope, ctx)?, bind(t, scope, ctx)?)))
                .collect::<Result<Vec<_>>>()?,
            else_: match else_ {
                Some(x) => Some(b(x)?),
                None => None,
            },
        },
        Expr::Cast { expr, ty } => BExpr::Cast(b(expr)?, type_from_name(ty)?),
        Expr::Function { name, args, distinct: _, star } => {
            if name == "__default" {
                return Ok(BExpr::Default);
            }
            if name == "__is_distinct" && args.len() == 2 {
                return Ok(BExpr::IsDistinct(b(&args[0])?, b(&args[1])?));
            }
            if AggFunc::from_name(name).is_some() || *star {
                return Err(err!(Semantic, "aggregate function {name}() is not allowed here"));
            }
            let mut bargs = Vec::with_capacity(args.len());
            for a in args {
                bargs.push(bind(a, scope, ctx)?);
            }
            if ctx.catalog.functions.contains_key(name) {
                BExpr::UserFunc(name.clone(), bargs)
            } else if is_builtin(name) {
                BExpr::Func(name.clone(), bargs)
            } else {
                return Err(err!(NotFound, "function {name}() does not exist"));
            }
        }
    })
}

/// Type inference used for result column metadata.
pub fn infer_type(e: &BExpr, cols: &[ScopeCol]) -> Option<DataType> {
    use BinaryOp::*;
    match e {
        BExpr::Lit(v) => v.data_type(),
        BExpr::Col(i) => cols.get(*i).and_then(|c| c.ty),
        BExpr::Cast(_, t) => Some(*t),
        BExpr::Neg(x) => infer_type(x, cols),
        BExpr::Not(_) | BExpr::IsNull(..) | BExpr::IsDistinct(..) | BExpr::InList(..) | BExpr::InSub(..)
        | BExpr::Exists(..) | BExpr::Between(..) | BExpr::Like { .. } => Some(DataType::Bool),
        BExpr::Bin(op, l, r) => match op {
            Eq | NotEq | Lt | LtEq | Gt | GtEq | And | Or => Some(DataType::Bool),
            Concat | JsonGetText => Some(DataType::Text),
            JsonGet => Some(DataType::Json),
            _ => {
                let (a, b) = (infer_type(l, cols), infer_type(r, cols));
                match (a, b) {
                    (Some(DataType::Float), _) | (_, Some(DataType::Float)) => Some(DataType::Float),
                    (Some(DataType::Decimal), _) | (_, Some(DataType::Decimal)) => Some(DataType::Decimal),
                    (Some(DataType::Date), Some(DataType::Date)) => Some(DataType::BigInt),
                    (Some(x), _) => Some(x),
                    (None, y) => y,
                }
            }
        },
        BExpr::Case { whens, else_, .. } => whens
            .iter()
            .find_map(|(_, t)| infer_type(t, cols))
            .or_else(|| else_.as_ref().and_then(|e| infer_type(e, cols))),
        BExpr::Func(name, args) => match name.as_str() {
            "now" | "current_timestamp" | "localtimestamp" | "clock_timestamp" | "transaction_timestamp"
            | "statement_timestamp" | "date_trunc" | "to_timestamp" => Some(DataType::Timestamp),
            "current_date" => Some(DataType::Date),
            "gen_random_uuid" | "gen_uuid" | "uuid_generate_v4" | "uuid" | "current_user_id" | "auth.uid" => {
                Some(DataType::Uuid)
            }
            "length" | "char_length" | "character_length" | "octet_length" | "strpos" | "position"
            | "json_array_length" | "jsonb_array_length" => Some(DataType::BigInt),
            "random" | "sqrt" | "power" | "pow" | "exp" | "ln" | "log" | "log10" | "pi" => Some(DataType::Float),
            "starts_with" | "ends_with" => Some(DataType::Bool),
            "json_build_object" | "jsonb_build_object" | "json_build_array" | "jsonb_build_array" | "to_json"
            | "to_jsonb" => Some(DataType::Json),
            "coalesce" | "ifnull" | "nullif" | "greatest" | "least" | "abs" | "round" | "trunc" | "floor"
            | "ceil" | "ceiling" | "sign" | "mod" => args.iter().find_map(|a| infer_type(a, cols)),
            "date_part" => None,
            _ => Some(DataType::Text),
        },
        _ => None,
    }
}

fn output_name(item: &Expr) -> String {
    match item {
        Expr::Column { name, .. } => name.clone(),
        Expr::Function { name, .. } => name.rsplit('.').next().unwrap_or(name).to_string(),
        Expr::Cast { expr, .. } => output_name(expr),
        Expr::Case { .. } => "case".into(),
        Expr::Exists { .. } => "exists".into(),
        Expr::Binary { op: BinaryOp::JsonGet | BinaryOp::JsonGetText, right, .. } => match right.as_ref() {
            Expr::Literal(Literal::String(s)) => s.clone(),
            _ => "?column?".into(),
        },
        _ => "?column?".into(),
    }
}

fn is_agg_call(e: &Expr) -> bool {
    matches!(e, Expr::Function { name, star, .. } if *star || AggFunc::from_name(name).is_some())
}

/// Does the expression contain an aggregate (not looking into sub-queries)?
fn contains_agg(e: &Expr) -> bool {
    let mut found = false;
    visit_expr(e, &mut |x| {
        if is_agg_call(x) {
            found = true;
        }
    });
    found
}

fn visit_expr(e: &Expr, f: &mut dyn FnMut(&Expr)) {
    f(e);
    match e {
        Expr::Unary { expr, .. } | Expr::IsNull { expr, .. } | Expr::Cast { expr, .. } => visit_expr(expr, f),
        Expr::Binary { left, right, .. } => {
            visit_expr(left, f);
            visit_expr(right, f);
        }
        Expr::InList { expr, list, .. } => {
            visit_expr(expr, f);
            list.iter().for_each(|x| visit_expr(x, f));
        }
        Expr::InSubquery { expr, .. } => visit_expr(expr, f),
        Expr::Between { expr, low, high, .. } => {
            visit_expr(expr, f);
            visit_expr(low, f);
            visit_expr(high, f);
        }
        Expr::Like { expr, pattern, .. } => {
            visit_expr(expr, f);
            visit_expr(pattern, f);
        }
        Expr::Case { operand, whens, else_ } => {
            if let Some(o) = operand {
                visit_expr(o, f);
            }
            for (w, t) in whens {
                visit_expr(w, f);
                visit_expr(t, f);
            }
            if let Some(x) = else_ {
                visit_expr(x, f);
            }
        }
        Expr::Function { args, .. } if !is_agg_call(e) => args.iter().for_each(|x| visit_expr(x, f)),
        _ => {}
    }
}

/// Replace aggregate calls with placeholders, registering them in `aggs`.
fn extract_aggs(e: &Expr, aggs: &mut Vec<(Expr, AggCall)>, scope: &Scope, ctx: &Ctx) -> Result<Expr> {
    if let Expr::Function { name, args, distinct, star } = e {
        if is_agg_call(e) {
            let idx = match aggs.iter().position(|(x, _)| x == e) {
                Some(i) => i,
                None => {
                    for a in args {
                        if contains_agg(a) {
                            return Err(err!(Semantic, "aggregate function calls cannot be nested"));
                        }
                    }
                    let call = if *star {
                        if name != "count" {
                            return Err(err!(Semantic, "{name}(*) is not valid; only count(*)"));
                        }
                        AggCall { func: AggFunc::CountStar, arg: None, distinct: false, extra: None }
                    } else {
                        let func = AggFunc::from_name(name).unwrap();
                        let want = if func == AggFunc::StringAgg { 2 } else { 1 };
                        if args.len() != want {
                            return Err(err!(Semantic, "{name}() takes {want} argument(s)"));
                        }
                        AggCall {
                            func,
                            arg: Some(bind(&args[0], scope, ctx)?),
                            distinct: *distinct,
                            extra: if want == 2 { Some(bind(&args[1], scope, ctx)?) } else { None },
                        }
                    };
                    aggs.push((e.clone(), call));
                    aggs.len() - 1
                }
            };
            return Ok(Expr::Param(AGG_PLACEHOLDER + idx));
        }
    }
    let r = |x: &Expr, aggs: &mut Vec<(Expr, AggCall)>| -> Result<Box<Expr>> { Ok(Box::new(extract_aggs(x, aggs, scope, ctx)?)) };
    Ok(match e {
        Expr::Unary { op, expr } => Expr::Unary { op: *op, expr: r(expr, aggs)? },
        Expr::Binary { op, left, right } => {
            let l = r(left, aggs)?;
            Expr::Binary { op: *op, left: l, right: r(right, aggs)? }
        }
        Expr::IsNull { expr, negated } => Expr::IsNull { expr: r(expr, aggs)?, negated: *negated },
        Expr::Cast { expr, ty } => Expr::Cast { expr: r(expr, aggs)?, ty: ty.clone() },
        Expr::InList { expr, list, negated } => {
            let x = r(expr, aggs)?;
            let mut l = Vec::new();
            for i in list {
                l.push(extract_aggs(i, aggs, scope, ctx)?);
            }
            Expr::InList { expr: x, list: l, negated: *negated }
        }
        Expr::Between { expr, low, high, negated } => {
            let a = r(expr, aggs)?;
            let b = r(low, aggs)?;
            Expr::Between { expr: a, low: b, high: r(high, aggs)?, negated: *negated }
        }
        Expr::Like { expr, pattern, negated, case_insensitive } => {
            let a = r(expr, aggs)?;
            Expr::Like { expr: a, pattern: r(pattern, aggs)?, negated: *negated, case_insensitive: *case_insensitive }
        }
        Expr::Case { operand, whens, else_ } => {
            let operand = match operand {
                Some(o) => Some(r(o, aggs)?),
                None => None,
            };
            let mut ws = Vec::new();
            for (w, t) in whens {
                ws.push((extract_aggs(w, aggs, scope, ctx)?, extract_aggs(t, aggs, scope, ctx)?));
            }
            let else_ = match else_ {
                Some(x) => Some(r(x, aggs)?),
                None => None,
            };
            Expr::Case { operand, whens: ws, else_ }
        }
        Expr::Function { name, args, distinct, star } => {
            let mut a = Vec::new();
            for x in args {
                a.push(extract_aggs(x, aggs, scope, ctx)?);
            }
            Expr::Function { name: name.clone(), args: a, distinct: *distinct, star: *star }
        }
        other => other.clone(),
    })
}

/// Rewrite a pre-aggregation expression to read from the aggregate output row.
fn post_agg(b: &BExpr, group: &[BExpr], scope: &Scope) -> Result<BExpr> {
    if let Some(k) = group.iter().position(|g| g == b) {
        return Ok(BExpr::Col(k));
    }
    let ng = group.len();
    let p = |x: &BExpr| -> Result<Box<BExpr>> { Ok(Box::new(post_agg(x, group, scope)?)) };
    Ok(match b {
        BExpr::Col(i) => {
            let c = &scope.cols[*i];
            let q = c.table.as_ref().map(|t| format!("{t}.")).unwrap_or_default();
            return Err(err!(
                Semantic,
                "column \"{q}{}\" must appear in the GROUP BY clause or be used in an aggregate function",
                c.name
            ));
        }
        BExpr::Param(p) if *p >= AGG_PLACEHOLDER => BExpr::Col(ng + p - AGG_PLACEHOLDER),
        BExpr::Neg(x) => BExpr::Neg(p(x)?),
        BExpr::Not(x) => BExpr::Not(p(x)?),
        BExpr::Bin(op, l, r) => BExpr::Bin(*op, p(l)?, p(r)?),
        BExpr::IsNull(x, n) => BExpr::IsNull(p(x)?, *n),
        BExpr::IsDistinct(l, r) => BExpr::IsDistinct(p(l)?, p(r)?),
        BExpr::InList(x, l, n) => {
            BExpr::InList(p(x)?, l.iter().map(|i| post_agg(i, group, scope)).collect::<Result<_>>()?, *n)
        }
        BExpr::InSub(x, s, n) => BExpr::InSub(p(x)?, s.clone(), *n),
        BExpr::Between(a, l, h, n) => BExpr::Between(p(a)?, p(l)?, p(h)?, *n),
        BExpr::Like { expr, pattern, negated, ci } => {
            BExpr::Like { expr: p(expr)?, pattern: p(pattern)?, negated: *negated, ci: *ci }
        }
        BExpr::Case { operand, whens, else_ } => BExpr::Case {
            operand: match operand {
                Some(o) => Some(p(o)?),
                None => None,
            },
            whens: whens
                .iter()
                .map(|(w, t)| Ok((post_agg(w, group, scope)?, post_agg(t, group, scope)?)))
                .collect::<Result<_>>()?,
            else_: match else_ {
                Some(e) => Some(p(e)?),
                None => None,
            },
        },
        BExpr::Cast(x, t) => BExpr::Cast(p(x)?, *t),
        BExpr::Func(n, a) => BExpr::Func(n.clone(), a.iter().map(|i| post_agg(i, group, scope)).collect::<Result<_>>()?),
        BExpr::UserFunc(n, a) => {
            BExpr::UserFunc(n.clone(), a.iter().map(|i| post_agg(i, group, scope)).collect::<Result<_>>()?)
        }
        other => other.clone(),
    })
}

// ---------- FROM clause ----------

struct Span {
    start: usize,
    cols: Vec<ScopeCol>,
    nullable: bool,
    source: SpanSource,
}

enum SpanSource {
    Table(String),
    Derived(Option<Plan>),
}

fn collect_spans(item: &FromItem, spans: &mut Vec<Span>, nullable: bool, ctx: &Ctx, outer: Option<&Scope>, correlated: &mut bool) -> Result<()> {
    let start = spans.iter().map(|s| s.cols.len()).sum();
    match item {
        FromItem::Table { name, alias } => {
            let t = ctx.catalog.table(name)?;
            check_privilege(ctx, t, Privilege::Select)?;
            let alias = alias.clone().unwrap_or_else(|| name.clone());
            let cols = t
                .columns
                .iter()
                .map(|c| ScopeCol { table: Some(alias.clone()), name: c.name.clone(), ty: Some(c.ty) })
                .collect();
            spans.push(Span { start, cols, nullable, source: SpanSource::Table(name.clone()) });
        }
        FromItem::Subquery { query, alias } => {
            let (planned, corr) = plan_query_inner(query, ctx, outer)?;
            *correlated |= corr;
            let cols = planned
                .cols
                .iter()
                .map(|c| ScopeCol { table: Some(alias.clone()), name: c.name.clone(), ty: c.ty })
                .collect();
            spans.push(Span { start, cols, nullable, source: SpanSource::Derived(Some(planned.plan)) });
        }
        FromItem::Join { left, right, kind, .. } => {
            let (ln, rn) = match kind {
                JoinKind::Inner | JoinKind::Cross => (nullable, nullable),
                JoinKind::Left => (nullable, true),
                JoinKind::Right => (true, nullable),
            };
            collect_spans(left, spans, ln, ctx, outer, correlated)?;
            collect_spans(right, spans, rn, ctx, outer, correlated)?;
        }
    }
    Ok(())
}

fn build_from(
    item: &FromItem,
    spans: &mut [Span],
    next: &mut usize,
    pushed: &mut [Vec<BExpr>],
    scope: &Scope,
    ctx: &Ctx,
) -> Result<(Plan, usize, usize)> {
    match item {
        FromItem::Table { .. } | FromItem::Subquery { .. } => {
            let i = *next;
            *next += 1;
            let span = &mut spans[i];
            let conj = std::mem::take(&mut pushed[i]);
            let plan = match &mut span.source {
                SpanSource::Table(name) => {
                    let t = ctx.catalog.table(name)?;
                    plan_table_scan(t, conj, false, PolicyCommand::Select, ctx)?
                }
                SpanSource::Derived(p) => {
                    let p = p.take().unwrap();
                    match BExpr::conjoin(conj) {
                        Some(pred) => Plan::Filter { input: Box::new(p), pred },
                        None => p,
                    }
                }
            };
            Ok((plan, span.start, span.cols.len()))
        }
        FromItem::Join { left, right, kind, on } => {
            let (lp, ls, lw) = build_from(left, spans, next, pushed, scope, ctx)?;
            let (rp, _, rw) = build_from(right, spans, next, pushed, scope, ctx)?;
            let width = lw + rw;
            let on_bound = match on {
                Some(e) => {
                    let b = bind(e, scope, ctx)?;
                    if let Some((lo, hi)) = b.column_range() {
                        if lo < ls || hi >= ls + width {
                            return Err(err!(Semantic, "JOIN ... ON can only reference tables of that join"));
                        }
                    }
                    Some(b.remap(&|i| i - ls))
                }
                None => None,
            };
            if *kind == JoinKind::Right {
                // plan as LEFT JOIN with swapped inputs, then restore column order
                let swapped = on_bound.map(|b| b.remap(&|i| if i < lw { i + rw } else { i - lw }));
                let join = make_join(rp, lp, JoinType::Left, swapped, rw, lw);
                let mut exprs: Vec<BExpr> = (rw..rw + lw).map(BExpr::Col).collect();
                exprs.extend((0..rw).map(BExpr::Col));
                return Ok((Plan::Project { input: Box::new(join), exprs }, ls, width));
            }
            let jt = if *kind == JoinKind::Left { JoinType::Left } else { JoinType::Inner };
            Ok((make_join(lp, rp, jt, on_bound, lw, rw), ls, width))
        }
    }
}

fn make_join(left: Plan, right: Plan, kind: JoinType, on: Option<BExpr>, lw: usize, rw: usize) -> Plan {
    let mut keys = Vec::new();
    let mut residual = Vec::new();
    if let Some(on) = on {
        for c in on.conjuncts() {
            if let BExpr::Bin(BinaryOp::Eq, a, b) = c {
                if !a.has_subquery() && !b.has_subquery() {
                    let side = |e: &BExpr| e.column_range().map(|(lo, hi)| if hi < lw { 0 } else if lo >= lw { 1 } else { 2 });
                    match (side(a), side(b)) {
                        (Some(0), Some(1)) => {
                            keys.push(((**a).clone(), b.remap(&|i| i - lw)));
                            continue;
                        }
                        (Some(1), Some(0)) => {
                            keys.push(((**b).clone(), a.remap(&|i| i - lw)));
                            continue;
                        }
                        _ => {}
                    }
                }
            }
            residual.push(c.clone());
        }
    }
    Plan::Join {
        left: Box::new(left),
        right: Box::new(right),
        kind,
        on: BExpr::conjoin(residual),
        keys,
        left_width: lw,
        right_width: rw,
    }
}

/// Is `e` usable as an index probe value (constant during the scan)?
fn is_probe(e: &BExpr) -> bool {
    !e.uses_columns() && !e.has_subquery() && !e.has_volatile()
}

fn flip(op: BinaryOp) -> BinaryOp {
    match op {
        BinaryOp::Lt => BinaryOp::Gt,
        BinaryOp::LtEq => BinaryOp::GtEq,
        BinaryOp::Gt => BinaryOp::Lt,
        BinaryOp::GtEq => BinaryOp::LtEq,
        o => o,
    }
}

/// Plan a scan of one table with the given predicates (bound against the table's columns),
/// adding the RLS predicate for `command` and picking the best index.
pub fn plan_table_scan(t: &TableDef, mut conj: Vec<BExpr>, with_rowid: bool, command: PolicyCommand, ctx: &Ctx) -> Result<Plan> {
    if let Some(rls) = rls_predicate(ctx, t, command, false)? {
        conj.push(rls);
    }
    let flat: Vec<BExpr> = conj.iter().flat_map(|c| c.conjuncts().into_iter().cloned()).collect();
    let ncols = t.columns.len();
    let mut eq: Vec<Option<BExpr>> = vec![None; ncols];
    let mut inlist: Vec<Option<Vec<BExpr>>> = vec![None; ncols];
    let mut lower: Vec<Option<(BExpr, bool)>> = vec![None; ncols];
    let mut upper: Vec<Option<(BExpr, bool)>> = vec![None; ncols];
    for c in &flat {
        match c {
            BExpr::Bin(op, a, b) => {
                let (col, val, op) = match (a.as_ref(), b.as_ref()) {
                    (BExpr::Col(i), v) if *i < ncols && is_probe(v) => (*i, v.clone(), *op),
                    (v, BExpr::Col(i)) if *i < ncols && is_probe(v) => (*i, v.clone(), flip(*op)),
                    _ => continue,
                };
                match op {
                    BinaryOp::Eq => eq[col] = Some(val),
                    BinaryOp::Gt => lower[col] = Some((val, false)),
                    BinaryOp::GtEq => lower[col] = Some((val, true)),
                    BinaryOp::Lt => upper[col] = Some((val, false)),
                    BinaryOp::LtEq => upper[col] = Some((val, true)),
                    _ => {}
                }
            }
            BExpr::Between(x, lo, hi, false) => {
                if let BExpr::Col(i) = x.as_ref() {
                    if *i < ncols && is_probe(lo) && is_probe(hi) {
                        lower[*i] = Some(((**lo).clone(), true));
                        upper[*i] = Some(((**hi).clone(), true));
                    }
                }
            }
            BExpr::InList(x, list, false) => {
                if let BExpr::Col(i) = x.as_ref() {
                    if *i < ncols && list.iter().all(is_probe) {
                        inlist[*i] = Some(list.clone());
                    }
                }
            }
            _ => {}
        }
    }
    let filter = BExpr::conjoin(conj);
    // pick the index with the longest equality prefix
    let mut best: Option<(usize, &crate::catalog::IndexDef, IndexRange)> = None;
    for idx in &t.indexes {
        let positions: Vec<usize> = idx.columns.iter().filter_map(|c| t.column_index(c)).collect();
        let mut prefix = Vec::new();
        for &p in &positions {
            match &eq[p] {
                Some(v) => prefix.push(v.clone()),
                None => break,
            }
        }
        let score;
        let range;
        if !prefix.is_empty() {
            score = prefix.len() * 10 + if idx.unique && prefix.len() == positions.len() { 5 } else { 0 };
            range = IndexRange::Eq(prefix);
        } else if let Some(list) = &inlist[positions[0]] {
            score = 4;
            range = IndexRange::In(list.clone());
        } else if lower[positions[0]].is_some() || upper[positions[0]].is_some() {
            score = if lower[positions[0]].is_some() && upper[positions[0]].is_some() { 3 } else { 2 };
            range = IndexRange::Range { lower: lower[positions[0]].clone(), upper: upper[positions[0]].clone() };
        } else {
            continue;
        }
        if best.as_ref().is_none_or(|(s, _, _)| score > *s) {
            best = Some((score, idx, range));
        }
    }
    Ok(match best {
        Some((_, idx, range)) => Plan::IndexScan {
            table: t.name.clone(),
            index: idx.name.clone(),
            range,
            filter,
            with_rowid,
            limit: None,
        },
        None => Plan::Scan { table: t.name.clone(), filter, with_rowid, limit: None },
    })
}

// ---------- SELECT ----------

pub fn plan_query(q: &Query, ctx: &Ctx, outer: Option<&Scope>) -> Result<Planned> {
    Ok(plan_query_inner(q, ctx, outer)?.0)
}

enum ProjItem {
    Col(usize),
    Expr(Expr),
}

fn const_usize(e: &Expr, what: &str, ctx: &Ctx) -> Result<BExpr> {
    let b = bind(e, &Scope::empty(), ctx)?;
    if b.uses_columns() {
        return Err(err!(Semantic, "{what} must not reference columns"));
    }
    Ok(b)
}

pub fn plan_query_inner(q: &Query, ctx: &Ctx, outer: Option<&Scope>) -> Result<(Planned, bool)> {
    // 1. FROM
    let mut spans = Vec::new();
    let mut derived_correlated = false;
    if let Some(from) = &q.from {
        collect_spans(from, &mut spans, false, ctx, outer, &mut derived_correlated)?;
    }
    let scope = Scope::new(spans.iter().flat_map(|s| s.cols.clone()).collect(), outer);

    // 2. WHERE with push-down
    let mut pushed: Vec<Vec<BExpr>> = vec![Vec::new(); spans.len()];
    let mut top_filter = Vec::new();
    if let Some(w) = &q.selection {
        if contains_agg(w) {
            return Err(err!(Semantic, "aggregate functions are not allowed in WHERE"));
        }
        let b = bind(w, &scope, ctx)?;
        for c in b.conjuncts() {
            let target = if c.has_subquery() {
                None
            } else {
                c.column_range().and_then(|(lo, hi)| {
                    spans.iter().position(|s| lo >= s.start && hi < s.start + s.cols.len() && !s.nullable)
                })
            };
            match target {
                Some(i) => {
                    let start = spans[i].start;
                    pushed[i].push(c.remap(&|x| x - start));
                }
                None => top_filter.push(c.clone()),
            }
        }
    }
    let mut plan = match &q.from {
        Some(from) => {
            let mut next = 0;
            build_from(from, &mut spans, &mut next, &mut pushed, &scope, ctx)?.0
        }
        None => Plan::Values { rows: vec![vec![]] },
    };
    if let Some(pred) = BExpr::conjoin(top_filter.clone()) {
        plan = Plan::Filter { input: Box::new(plan), pred };
    }

    // 3. projection list
    let mut items: Vec<(ProjItem, String)> = Vec::new();
    for item in &q.projection {
        match item {
            SelectItem::Wildcard => {
                if scope.cols.is_empty() {
                    return Err(err!(Semantic, "SELECT * with no tables specified is not valid"));
                }
                for (i, c) in scope.cols.iter().enumerate() {
                    items.push((ProjItem::Col(i), c.name.clone()));
                }
            }
            SelectItem::QualifiedWildcard(t) => {
                let before = items.len();
                for (i, c) in scope.cols.iter().enumerate() {
                    if c.table.as_deref() == Some(t.as_str()) {
                        items.push((ProjItem::Col(i), c.name.clone()));
                    }
                }
                if items.len() == before {
                    return Err(err!(Semantic, "missing FROM-clause entry for table \"{t}\""));
                }
            }
            SelectItem::Expr { expr, alias } => {
                let name = alias.clone().unwrap_or_else(|| output_name(expr));
                items.push((ProjItem::Expr(expr.clone()), name));
            }
        }
    }
    let names: Vec<String> = items.iter().map(|(_, n)| n.clone()).collect();

    let has_agg = !q.group_by.is_empty()
        || q.having.is_some()
        || items.iter().any(|(i, _)| matches!(i, ProjItem::Expr(e) if contains_agg(e)))
        || q.order_by.iter().any(|o| contains_agg(&o.expr));

    // Resolve `ORDER BY`/`GROUP BY` ordinals and output aliases to expressions.
    let alias_expr = |e: &Expr| -> Option<Expr> {
        match e {
            Expr::Literal(Literal::Number(n)) => {
                let k: usize = n.parse().ok()?;
                match items.get(k.checked_sub(1)?) {
                    Some((ProjItem::Expr(x), _)) => Some(x.clone()),
                    Some((ProjItem::Col(i), _)) => {
                        let c = &scope.cols[*i];
                        Some(Expr::Column { table: c.table.clone(), name: c.name.clone() })
                    }
                    None => None,
                }
            }
            Expr::Column { table: None, name } => {
                if scope.cols.iter().any(|c| &c.name == name) {
                    return None;
                }
                items.iter().find(|(_, n)| n == name).and_then(|(i, _)| match i {
                    ProjItem::Expr(x) => Some(x.clone()),
                    ProjItem::Col(_) => None,
                })
            }
            _ => None,
        }
    };

    let mut out_exprs: Vec<BExpr> = Vec::new();
    let mut out_types: Vec<Option<DataType>> = Vec::new();
    let mut sort_keys: Vec<SortKey> = Vec::new();
    let mut hidden = 0usize;

    if has_agg {
        let mut group_bound = Vec::new();
        for g in &q.group_by {
            let g = alias_expr(g).unwrap_or_else(|| g.clone());
            if contains_agg(&g) {
                return Err(err!(Semantic, "aggregate functions are not allowed in GROUP BY"));
            }
            group_bound.push(bind(&g, &scope, ctx)?);
        }
        let mut aggs: Vec<(Expr, AggCall)> = Vec::new();
        let mut post_items = Vec::new();
        for (item, _) in &items {
            let b = match item {
                ProjItem::Col(i) => BExpr::Col(*i),
                ProjItem::Expr(e) => {
                    let x = extract_aggs(e, &mut aggs, &scope, ctx)?;
                    bind(&x, &scope, ctx)?
                }
            };
            post_items.push(b);
        }
        let having = match &q.having {
            Some(h) => {
                let x = extract_aggs(h, &mut aggs, &scope, ctx)?;
                Some(bind(&x, &scope, ctx)?)
            }
            None => None,
        };
        let mut order_pre = Vec::new();
        for o in &q.order_by {
            let e = alias_expr(&o.expr).unwrap_or_else(|| o.expr.clone());
            let x = extract_aggs(&e, &mut aggs, &scope, ctx)?;
            order_pre.push(bind(&x, &scope, ctx)?);
        }
        // agg output types
        let mut agg_cols: Vec<ScopeCol> = group_bound
            .iter()
            .map(|g| ScopeCol { table: None, name: String::new(), ty: infer_type(g, &scope.cols) })
            .collect();
        for (_, a) in &aggs {
            let ty = match a.func {
                AggFunc::Count | AggFunc::CountStar => Some(DataType::BigInt),
                AggFunc::Avg => match a.arg.as_ref().and_then(|x| infer_type(x, &scope.cols)) {
                    Some(DataType::Float) => Some(DataType::Float),
                    _ => Some(DataType::Decimal),
                },
                AggFunc::StringAgg => Some(DataType::Text),
                AggFunc::JsonAgg => Some(DataType::Json),
                AggFunc::BoolAnd | AggFunc::BoolOr => Some(DataType::Bool),
                AggFunc::Sum => match a.arg.as_ref().and_then(|x| infer_type(x, &scope.cols)) {
                    Some(DataType::Float) => Some(DataType::Float),
                    Some(DataType::Decimal) => Some(DataType::Decimal),
                    _ => Some(DataType::BigInt),
                },
                _ => a.arg.as_ref().and_then(|x| infer_type(x, &scope.cols)),
            };
            agg_cols.push(ScopeCol { table: None, name: a.func.name().into(), ty });
        }
        let ng = group_bound.len();
        plan = Plan::Aggregate {
            input: Box::new(plan),
            group: group_bound.clone(),
            aggs: aggs.into_iter().map(|(_, a)| a).collect(),
        };
        if let Some(h) = having {
            plan = Plan::Filter { input: Box::new(plan), pred: post_agg(&h, &group_bound, &scope)? };
        }
        for b in &post_items {
            let pb = post_agg(b, &group_bound, &scope)?;
            out_types.push(infer_type(&pb, &agg_cols));
            out_exprs.push(pb);
        }
        for (o, pre) in q.order_by.iter().zip(order_pre) {
            let pb = post_agg(&pre, &group_bound, &scope)?;
            let idx = match out_exprs.iter().position(|e| *e == pb) {
                Some(i) => i,
                None => {
                    out_exprs.push(pb);
                    hidden += 1;
                    out_exprs.len() - 1
                }
            };
            sort_keys.push(SortKey { expr: BExpr::Col(idx), desc: o.desc, nulls_first: o.nulls_first.unwrap_or(o.desc) });
        }
        let _ = ng;
    } else {
        for (item, _) in &items {
            let b = match item {
                ProjItem::Col(i) => BExpr::Col(*i),
                ProjItem::Expr(e) => bind(e, &scope, ctx)?,
            };
            out_types.push(infer_type(&b, &scope.cols));
            out_exprs.push(b);
        }
        for o in &q.order_by {
            let e = alias_expr(&o.expr).unwrap_or_else(|| o.expr.clone());
            let b = bind(&e, &scope, ctx)?;
            let idx = match out_exprs.iter().position(|x| *x == b) {
                Some(i) => i,
                None => {
                    out_exprs.push(b);
                    hidden += 1;
                    out_exprs.len() - 1
                }
            };
            sort_keys.push(SortKey { expr: BExpr::Col(idx), desc: o.desc, nulls_first: o.nulls_first.unwrap_or(o.desc) });
        }
    }
    if q.distinct && hidden > 0 {
        return Err(err!(Semantic, "for SELECT DISTINCT, ORDER BY expressions must appear in the select list"));
    }

    let visible = out_exprs.len() - hidden;
    let limit = match &q.limit {
        Some(l) => Some(const_usize(l, "LIMIT", ctx)?),
        None => None,
    };
    let offset = match &q.offset {
        Some(o) => Some(const_usize(o, "OFFSET", ctx)?),
        None => None,
    };

    // LIMIT push-down into a plain single-table scan
    let simple = !has_agg && sort_keys.is_empty() && !q.distinct && top_filter.is_empty();
    if simple {
        let n = match (&limit, &offset) {
            (Some(BExpr::Lit(Value::Int(l))), None) => Some(*l as usize),
            (Some(BExpr::Lit(Value::Int(l))), Some(BExpr::Lit(Value::Int(o)))) => Some((*l + *o) as usize),
            _ => None,
        };
        if let Some(n) = n {
            match &mut plan {
                Plan::Scan { limit, .. } | Plan::IndexScan { limit, .. } => *limit = Some(n),
                _ => {}
            }
        }
    }

    plan = Plan::Project { input: Box::new(plan), exprs: out_exprs };
    if q.distinct {
        plan = Plan::Distinct { input: Box::new(plan) };
    }
    if !sort_keys.is_empty() {
        plan = Plan::Sort { input: Box::new(plan), keys: sort_keys };
    }
    if limit.is_some() || offset.is_some() {
        plan = Plan::Limit { input: Box::new(plan), limit, offset };
    }
    if hidden > 0 {
        plan = Plan::Project { input: Box::new(plan), exprs: (0..visible).map(BExpr::Col).collect() };
    }

    let tables: Vec<Option<String>> = items
        .iter()
        .map(|(i, _)| match i {
            ProjItem::Col(c) => scope.cols[*c].table.clone(),
            ProjItem::Expr(Expr::Column { .. }) => None,
            _ => None,
        })
        .collect();
    let cols = names
        .into_iter()
        .zip(out_types)
        .zip(tables)
        .map(|((name, ty), table)| OutCol { name, table, ty })
        .collect();
    let correlated = scope.correlated.get() || derived_correlated;
    Ok((Planned { plan, cols }, correlated))
}
