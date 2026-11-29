//! Expression evaluation and built-in scalar functions.

use crate::context::{Ctx, Env, Identity};
use crate::exec;
use crate::plan::{BExpr, SubPlan, SubResult};
use drix_core::encoding::encode_key;
use drix_core::{err, timestamp_to_datetime, DataType, Decimal, Result, Value};
use drix_sql::ast::BinaryOp;
use chrono::{Datelike, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Timelike, Utc};
use rand::Rng;
use std::cmp::Ordering;
use std::collections::HashSet;
use std::rc::Rc;

pub fn eval(e: &BExpr, env: &Env, ctx: &Ctx) -> Result<Value> {
    Ok(match e {
        BExpr::Lit(v) => v.clone(),
        BExpr::Col(i) => env.row.get(*i).cloned().ok_or_else(|| err!(Internal, "column index {i} out of range"))?,
        BExpr::Outer(level, i) => {
            let mut cur = env.parent;
            for _ in 0..*level {
                cur = cur.and_then(|p| p.parent);
            }
            let p = cur.ok_or_else(|| err!(Internal, "outer reference without outer row"))?;
            p.row.get(*i).cloned().ok_or_else(|| err!(Internal, "outer column {i} out of range"))?
        }
        BExpr::Param(i) => ctx.param(*i)?,
        BExpr::Neg(x) => match eval(x, env, ctx)? {
            Value::Null => Value::Null,
            Value::Int(i) => Value::Int(i.checked_neg().ok_or_else(|| err!(Type, "integer out of range"))?),
            Value::Float(f) => Value::Float(-f),
            Value::Decimal(d) => Value::Decimal(-d),
            v => return Err(err!(Type, "cannot negate {}", v.type_label())),
        },
        BExpr::Not(x) => match eval(x, env, ctx)?.as_bool()? {
            None => Value::Null,
            Some(b) => Value::Bool(!b),
        },
        BExpr::Bin(BinaryOp::And, l, r) => {
            let a = eval(l, env, ctx)?.as_bool()?;
            if a == Some(false) {
                return Ok(Value::Bool(false));
            }
            let b = eval(r, env, ctx)?.as_bool()?;
            match (a, b) {
                (_, Some(false)) => Value::Bool(false),
                (Some(true), Some(true)) => Value::Bool(true),
                _ => Value::Null,
            }
        }
        BExpr::Bin(BinaryOp::Or, l, r) => {
            let a = eval(l, env, ctx)?.as_bool()?;
            if a == Some(true) {
                return Ok(Value::Bool(true));
            }
            let b = eval(r, env, ctx)?.as_bool()?;
            match (a, b) {
                (_, Some(true)) => Value::Bool(true),
                (Some(false), Some(false)) => Value::Bool(false),
                _ => Value::Null,
            }
        }
        BExpr::Bin(op, l, r) => {
            let a = eval(l, env, ctx)?;
            let b = eval(r, env, ctx)?;
            binary(*op, a, b)?
        }
        BExpr::IsNull(x, negated) => Value::Bool(eval(x, env, ctx)?.is_null() != *negated),
        BExpr::IsDistinct(l, r) => {
            let a = eval(l, env, ctx)?;
            let b = eval(r, env, ctx)?;
            Value::Bool(match (a.is_null(), b.is_null()) {
                (true, true) => false,
                (true, false) | (false, true) => true,
                _ => a.sql_cmp(&b)? != Some(Ordering::Equal),
            })
        }
        BExpr::InList(x, list, negated) => {
            let v = eval(x, env, ctx)?;
            if v.is_null() {
                return Ok(Value::Null);
            }
            let mut saw_null = false;
            for item in list {
                let iv = eval(item, env, ctx)?;
                match v.sql_cmp(&iv)? {
                    Some(Ordering::Equal) => return Ok(Value::Bool(!negated)),
                    None => saw_null = true,
                    _ => {}
                }
            }
            if saw_null {
                Value::Null
            } else {
                Value::Bool(*negated)
            }
        }
        BExpr::InSub(x, sub, negated) => {
            let v = eval(x, env, ctx)?;
            if v.is_null() {
                return Ok(Value::Null);
            }
            let res = subquery(sub, env, ctx)?;
            let found = if let Some(t) = res.rows.first().and_then(|r| r.first()).and_then(|x| x.data_type()) {
                let probe = v.cast_to(t).unwrap_or(v.clone());
                res.keys.contains(&encode_key(&[probe]))
                    || res.rows.iter().any(|r| r[0].sql_cmp(&v).ok().flatten() == Some(Ordering::Equal))
            } else {
                false
            };
            if found {
                Value::Bool(!negated)
            } else if res.has_null {
                Value::Null
            } else {
                Value::Bool(*negated)
            }
        }
        BExpr::Exists(sub, negated) => {
            let res = subquery(sub, env, ctx)?;
            Value::Bool(res.rows.is_empty() == *negated)
        }
        BExpr::ScalarSub(sub) => {
            let res = subquery(sub, env, ctx)?;
            if res.rows.len() > 1 {
                return Err(err!(Semantic, "more than one row returned by a subquery used as an expression"));
            }
            res.rows.first().and_then(|r| r.first().cloned()).unwrap_or(Value::Null)
        }
        BExpr::Between(x, lo, hi, negated) => {
            let v = eval(x, env, ctx)?;
            let l = eval(lo, env, ctx)?;
            let h = eval(hi, env, ctx)?;
            let a = v.sql_cmp(&l)?.map(|o| o != Ordering::Less);
            let b = v.sql_cmp(&h)?.map(|o| o != Ordering::Greater);
            match (a, b) {
                (Some(a), Some(b)) => Value::Bool((a && b) != *negated),
                (Some(false), None) | (None, Some(false)) => Value::Bool(*negated),
                _ => Value::Null,
            }
        }
        BExpr::Like { expr, pattern, negated, ci } => {
            let v = eval(expr, env, ctx)?;
            let p = eval(pattern, env, ctx)?;
            if v.is_null() || p.is_null() {
                return Ok(Value::Null);
            }
            let (s, pat) = if *ci {
                (v.to_text().to_lowercase(), p.to_text().to_lowercase())
            } else {
                (v.to_text(), p.to_text())
            };
            Value::Bool(like_match(&s, &pat) != *negated)
        }
        BExpr::Case { operand, whens, else_ } => {
            let op = match operand {
                Some(o) => Some(eval(o, env, ctx)?),
                None => None,
            };
            for (w, t) in whens {
                let hit = match &op {
                    Some(ov) => ov.sql_cmp(&eval(w, env, ctx)?)? == Some(Ordering::Equal),
                    None => eval(w, env, ctx)?.truthy(),
                };
                if hit {
                    return eval(t, env, ctx);
                }
            }
            match else_ {
                Some(e) => eval(e, env, ctx)?,
                None => Value::Null,
            }
        }
        BExpr::Cast(x, ty) => eval(x, env, ctx)?.cast_to(*ty)?,
        BExpr::Func(name, args) => {
            let mut vals = Vec::with_capacity(args.len());
            for a in args {
                vals.push(eval(a, env, ctx)?);
            }
            call_builtin(name, vals, ctx)?
        }
        BExpr::UserFunc(name, args) => {
            let mut vals = Vec::with_capacity(args.len());
            for a in args {
                vals.push(eval(a, env, ctx)?);
            }
            call_user_function(name, vals, ctx)?
        }
        BExpr::Default => return Err(err!(Semantic, "DEFAULT is not allowed in this context")),
    })
}

fn subquery(sub: &SubPlan, env: &Env, ctx: &Ctx) -> Result<Rc<SubResult>> {
    if !sub.correlated {
        if let Some(r) = sub.cache.0.borrow().as_ref() {
            return Ok(r.clone());
        }
    }
    let rows = exec::run(&sub.plan, ctx, if sub.correlated { Some(env) } else { None })?;
    let mut keys = HashSet::new();
    let mut has_null = false;
    for r in &rows {
        if let Some(v) = r.first() {
            if v.is_null() {
                has_null = true;
            } else {
                keys.insert(encode_key(std::slice::from_ref(v)));
            }
        }
    }
    let res = Rc::new(SubResult { rows, keys, has_null });
    if !sub.correlated {
        *sub.cache.0.borrow_mut() = Some(res.clone());
    }
    Ok(res)
}

pub fn eval_bool(e: &BExpr, env: &Env, ctx: &Ctx) -> Result<bool> {
    Ok(eval(e, env, ctx)?.truthy())
}

// ---------- operators ----------

fn numeric_text(v: Value) -> Value {
    if let Value::Text(s) = &v {
        let t = s.trim();
        if let Ok(i) = t.parse::<i64>() {
            return Value::Int(i);
        }
        if let Ok(d) = t.parse::<Decimal>() {
            return Value::Decimal(d);
        }
        if let Ok(f) = t.parse::<f64>() {
            return Value::Float(f);
        }
    }
    v
}

pub fn binary(op: BinaryOp, a: Value, b: Value) -> Result<Value> {
    use BinaryOp::*;
    match op {
        Eq | NotEq | Lt | LtEq | Gt | GtEq => {
            let Some(ord) = a.sql_cmp(&b)? else { return Ok(Value::Null) };
            Ok(Value::Bool(match op {
                Eq => ord == Ordering::Equal,
                NotEq => ord != Ordering::Equal,
                Lt => ord == Ordering::Less,
                LtEq => ord != Ordering::Greater,
                Gt => ord == Ordering::Greater,
                _ => ord != Ordering::Less,
            }))
        }
        Concat => {
            if a.is_null() || b.is_null() {
                return Ok(Value::Null);
            }
            if let (Value::Json(x), Value::Json(y)) = (&a, &b) {
                return Ok(Value::Json(json_concat(x, y)));
            }
            Ok(Value::Text(a.to_text() + &b.to_text()))
        }
        JsonGet | JsonGetText => json_get(&a, &b, op == JsonGetText),
        Add | Sub | Mul | Div | Mod => arith(op, a, b),
        And | Or => unreachable!(),
    }
}

fn json_concat(a: &serde_json::Value, b: &serde_json::Value) -> serde_json::Value {
    use serde_json::Value as J;
    match (a, b) {
        (J::Object(x), J::Object(y)) => {
            let mut m = x.clone();
            for (k, v) in y {
                m.insert(k.clone(), v.clone());
            }
            J::Object(m)
        }
        (J::Array(x), J::Array(y)) => J::Array(x.iter().chain(y.iter()).cloned().collect()),
        (J::Array(x), other) => {
            let mut v = x.clone();
            v.push(other.clone());
            J::Array(v)
        }
        (x, y) => J::Array(vec![x.clone(), y.clone()]),
    }
}

fn arith(op: BinaryOp, a: Value, b: Value) -> Result<Value> {
    use BinaryOp::*;
    if a.is_null() || b.is_null() {
        return Ok(Value::Null);
    }
    let a = numeric_text(a);
    let b = numeric_text(b);
    let overflow = || err!(Type, "numeric value out of range");
    Ok(match (&a, &b) {
        (Value::Int(x), Value::Int(y)) => Value::Int(match op {
            Add => x.checked_add(*y).ok_or_else(overflow)?,
            Sub => x.checked_sub(*y).ok_or_else(overflow)?,
            Mul => x.checked_mul(*y).ok_or_else(overflow)?,
            Div => {
                if *y == 0 {
                    return Err(err!(Semantic, "division by zero"));
                }
                x.checked_div(*y).ok_or_else(overflow)?
            }
            Mod => {
                if *y == 0 {
                    return Err(err!(Semantic, "division by zero"));
                }
                x % y
            }
            _ => unreachable!(),
        }),
        (Value::Int(_) | Value::Decimal(_), Value::Int(_) | Value::Decimal(_)) => {
            let to_d = |v: &Value| match v {
                Value::Int(i) => Decimal::from(*i),
                Value::Decimal(d) => *d,
                _ => unreachable!(),
            };
            let (x, y) = (to_d(&a), to_d(&b));
            Value::Decimal(match op {
                Add => x.checked_add(y).ok_or_else(overflow)?,
                Sub => x.checked_sub(y).ok_or_else(overflow)?,
                Mul => x.checked_mul(y).ok_or_else(overflow)?,
                Div => {
                    if y.is_zero() {
                        return Err(err!(Semantic, "division by zero"));
                    }
                    x.checked_div(y).ok_or_else(overflow)?
                }
                Mod => {
                    if y.is_zero() {
                        return Err(err!(Semantic, "division by zero"));
                    }
                    x.checked_rem(y).ok_or_else(overflow)?
                }
                _ => unreachable!(),
            })
        }
        (Value::Int(_) | Value::Float(_) | Value::Decimal(_), Value::Int(_) | Value::Float(_) | Value::Decimal(_)) => {
            let x = a.as_f64().unwrap();
            let y = b.as_f64().unwrap();
            Value::Float(match op {
                Add => x + y,
                Sub => x - y,
                Mul => x * y,
                Div => {
                    if y == 0.0 {
                        return Err(err!(Semantic, "division by zero"));
                    }
                    x / y
                }
                Mod => x % y,
                _ => unreachable!(),
            })
        }
        (Value::Date(d), Value::Int(n)) if matches!(op, Add | Sub) => {
            let n = *n as i32;
            Value::Date(if op == Add { d + n } else { d - n })
        }
        (Value::Date(x), Value::Date(y)) if op == Sub => Value::Int((*x - *y) as i64),
        (Value::Timestamp(x), Value::Timestamp(y)) if op == Sub => Value::Float((*x - *y) as f64 / 1e6),
        _ => {
            return Err(err!(
                Type,
                "operator {} is not defined for {} and {}",
                op.symbol(),
                a.type_label(),
                b.type_label()
            ))
        }
    })
}

fn json_get(a: &Value, b: &Value, as_text: bool) -> Result<Value> {
    if a.is_null() || b.is_null() {
        return Ok(Value::Null);
    }
    let parsed;
    let j = match a {
        Value::Json(j) => j,
        Value::Text(s) => {
            parsed = serde_json::from_str::<serde_json::Value>(s).map_err(|e| err!(Type, "invalid JSON: {e}"))?;
            &parsed
        }
        other => return Err(err!(Type, "operator -> requires JSON, got {}", other.type_label())),
    };
    let found = match b {
        Value::Int(i) => match j {
            serde_json::Value::Array(arr) => {
                let idx = if *i < 0 { arr.len() as i64 + i } else { *i };
                if idx < 0 { None } else { arr.get(idx as usize) }
            }
            _ => None,
        },
        other => j.get(other.to_text()),
    };
    Ok(match found {
        None | Some(serde_json::Value::Null) if as_text => Value::Null,
        None => Value::Null,
        Some(v) if as_text => match v {
            serde_json::Value::String(s) => Value::Text(s.clone()),
            other => Value::Text(other.to_string()),
        },
        Some(v) => Value::Json(v.clone()),
    })
}

/// SQL LIKE with `%` and `_` wildcards and `\` escapes.
pub fn like_match(s: &str, p: &str) -> bool {
    let s: Vec<char> = s.chars().collect();
    let p: Vec<char> = p.chars().collect();
    let (mut si, mut pi) = (0usize, 0usize);
    let mut star: Option<(usize, usize)> = None;
    while si < s.len() {
        if pi < p.len() {
            match p[pi] {
                '%' => {
                    star = Some((pi, si));
                    pi += 1;
                    continue;
                }
                '_' => {
                    si += 1;
                    pi += 1;
                    continue;
                }
                '\\' if pi + 1 < p.len() => {
                    if p[pi + 1] == s[si] {
                        si += 1;
                        pi += 2;
                        continue;
                    }
                }
                c if c == s[si] => {
                    si += 1;
                    pi += 1;
                    continue;
                }
                _ => {}
            }
        }
        match star {
            Some((sp, ss)) => {
                pi = sp + 1;
                si = ss + 1;
                star = Some((sp, ss + 1));
            }
            None => return false,
        }
    }
    while pi < p.len() && p[pi] == '%' {
        pi += 1;
    }
    pi == p.len()
}

// ---------- user-defined functions ----------

fn call_user_function(name: &str, args: Vec<Value>, ctx: &Ctx) -> Result<Value> {
    let def = ctx
        .catalog
        .functions
        .get(name)
        .ok_or_else(|| err!(NotFound, "function {name}() does not exist"))?;
    if ctx.depth > 32 {
        return Err(err!(Semantic, "stack depth limit exceeded while calling {name}() (infinite recursion?)"));
    }
    if args.len() != def.params.len() {
        return Err(err!(Semantic, "function {name}() expects {} argument(s), got {}", def.params.len(), args.len()));
    }
    let mut vals = Vec::with_capacity(args.len());
    for (v, (pname, ty)) in args.into_iter().zip(&def.params) {
        vals.push(v.cast_to(*ty).map_err(|e| err!(Type, "argument {pname} of {name}(): {}", e.message))?);
    }
    let definer;
    let identity: &Identity = if def.security_definer {
        let mut d = identity_for(ctx.catalog, &def.owner);
        d.session_user = ctx.identity.session_user.clone();
        d.session_user_id = ctx.identity.session_user_id.clone();
        definer = d;
        &definer
    } else {
        ctx.identity
    };
    let cacheable = def.volatility != "volatile";
    let cache_key = (format!("{name}:{}", identity.user), encode_key(&vals));
    if cacheable {
        if let Some(v) = ctx.shared.func_results.borrow().get(&cache_key) {
            return Ok(v.clone());
        }
    }
    let param_names: Vec<String> = def.params.iter().map(|(n, _)| n.clone()).collect();
    let child = Ctx {
        pages: ctx.pages,
        catalog: ctx.catalog,
        identity,
        shared: ctx.shared,
        now: ctx.now,
        params: &vals,
        param_names: &param_names,
        depth: ctx.depth + 1,
    };
    let planned = {
        let existing = ctx.shared.func_plans.borrow().get(&cache_key.0).cloned();
        match existing {
            Some(p) => p,
            None => {
                let q = drix_sql::parse_query(&def.body)
                    .map_err(|e| err!(Semantic, "in body of function {name}(): {}", e.message))?;
                let p = Rc::new(crate::planner::plan_query(&q, &child, None)?);
                ctx.shared.func_plans.borrow_mut().insert(cache_key.0.clone(), p.clone());
                p
            }
        }
    };
    let rows = exec::run(&planned.plan, &child, None)?;
    let out = rows.into_iter().next().and_then(|r| r.into_iter().next()).unwrap_or(Value::Null).cast_to(def.returns)?;
    if cacheable {
        ctx.shared.func_results.borrow_mut().insert(cache_key, out.clone());
    }
    Ok(out)
}

pub fn identity_for(catalog: &crate::catalog::Catalog, role: &str) -> Identity {
    match catalog.roles.get(role) {
        Some(r) => {
            let mut roles = catalog.effective_roles(role);
            if r.login {
                roles.push("authenticated".into());
            }
            Identity {
                user: r.name.clone(),
                user_id: r.id.clone(),
                superuser: r.superuser,
                bypass_rls: r.bypass_rls,
                roles,
                session_user: r.name.clone(),
                session_user_id: r.id.clone(),
            }
        }
        None => Identity::system(),
    }
}

// ---------- built-in functions ----------

pub const BUILTINS: &[&str] = &[
    "now", "current_timestamp", "localtimestamp", "transaction_timestamp", "statement_timestamp", "clock_timestamp",
    "current_date", "current_user", "session_user", "current_role", "user", "current_user_id", "auth.uid",
    "auth.role", "gen_random_uuid", "gen_uuid", "uuid_generate_v4", "uuid", "random", "lower", "upper", "length",
    "char_length", "character_length", "octet_length", "trim", "btrim", "ltrim", "rtrim", "substr", "substring",
    "replace", "concat", "concat_ws", "left", "right", "strpos", "position", "split_part", "starts_with",
    "ends_with", "reverse", "repeat", "initcap", "lpad", "rpad", "coalesce", "ifnull", "nullif", "greatest", "least",
    "abs", "round", "floor", "ceil", "ceiling", "sqrt", "power", "pow", "exp", "ln", "log", "log10", "mod", "sign",
    "trunc", "pi", "date_trunc", "date_part", "to_timestamp", "json_build_object", "jsonb_build_object",
    "json_build_array", "jsonb_build_array", "to_json", "to_jsonb", "json_typeof", "jsonb_typeof",
    "json_array_length", "jsonb_array_length", "typeof", "pg_typeof", "version", "md5_hex",
];

pub fn is_builtin(name: &str) -> bool {
    BUILTINS.contains(&name)
}

fn arity(name: &str, args: &[Value], min: usize, max: usize) -> Result<()> {
    if args.len() < min || args.len() > max {
        if min == max {
            return Err(err!(Semantic, "function {name}() takes {min} argument(s), got {}", args.len()));
        }
        return Err(err!(Semantic, "function {name}() takes {min} to {max} arguments, got {}", args.len()));
    }
    Ok(())
}

fn text_arg(v: &Value) -> String {
    v.to_text()
}

fn int_arg(name: &str, v: &Value) -> Result<i64> {
    v.as_i64()?.ok_or_else(|| err!(Type, "argument of {name}() must not be NULL"))
}

fn float_fn(v: &Value, f: impl Fn(f64) -> f64) -> Result<Value> {
    match v {
        Value::Null => Ok(Value::Null),
        other => {
            let x = other.as_f64().ok_or_else(|| err!(Type, "expected a number, got {}", other.type_label()))?;
            Ok(Value::Float(f(x)))
        }
    }
}

fn ts_of(v: &Value) -> Result<Option<i64>> {
    Ok(match v {
        Value::Null => None,
        Value::Timestamp(t) => Some(*t),
        Value::Date(d) => Some(*d as i64 * 86_400_000_000),
        Value::Text(s) => Some(drix_core::parse_timestamp(s)?),
        other => return Err(err!(Type, "expected a TIMESTAMP, got {}", other.type_label())),
    })
}

pub fn call_builtin(name: &str, args: Vec<Value>, ctx: &Ctx) -> Result<Value> {
    // NULL-propagating string helpers
    let any_null = args.iter().any(|a| a.is_null());
    Ok(match name {
        "now" | "current_timestamp" | "localtimestamp" | "transaction_timestamp" | "statement_timestamp" => {
            Value::Timestamp(ctx.now)
        }
        "clock_timestamp" => Value::now(),
        "current_date" => Value::Date(ctx.now.div_euclid(86_400_000_000) as i32),
        "current_user" | "current_role" | "user" => Value::Text(ctx.identity.user.clone()),
        "session_user" | "auth.role" => Value::Text(ctx.identity.session_user.clone()),
        "current_user_id" | "auth.uid" => match uuid::Uuid::parse_str(&ctx.identity.session_user_id) {
            Ok(u) => Value::Uuid(u),
            Err(_) => Value::Text(ctx.identity.session_user_id.clone()),
        },
        "gen_random_uuid" | "gen_uuid" | "uuid_generate_v4" | "uuid" => Value::Uuid(uuid::Uuid::new_v4()),
        "random" => Value::Float(rand::thread_rng().gen::<f64>()),
        "pi" => Value::Float(std::f64::consts::PI),
        "version" => Value::Text(format!("DrixDB {}", env!("CARGO_PKG_VERSION"))),
        "coalesce" | "ifnull" => args.into_iter().find(|v| !v.is_null()).unwrap_or(Value::Null),
        "nullif" => {
            arity(name, &args, 2, 2)?;
            if args[0].sql_cmp(&args[1])? == Some(Ordering::Equal) {
                Value::Null
            } else {
                args[0].clone()
            }
        }
        "greatest" | "least" => {
            let mut best: Option<Value> = None;
            for v in args.into_iter().filter(|v| !v.is_null()) {
                best = Some(match best {
                    None => v,
                    Some(b) => {
                        let ord = v.sql_cmp(&b)?.unwrap_or(Ordering::Equal);
                        if (name == "greatest") == (ord == Ordering::Greater) { v } else { b }
                    }
                });
            }
            best.unwrap_or(Value::Null)
        }
        "typeof" | "pg_typeof" => {
            arity(name, &args, 1, 1)?;
            Value::Text(args[0].type_label().to_lowercase())
        }
        "concat" => Value::Text(args.iter().map(|v| v.to_text()).collect()),
        "concat_ws" => {
            if args.is_empty() || args[0].is_null() {
                return Ok(Value::Null);
            }
            let sep = args[0].to_text();
            let parts: Vec<String> = args[1..].iter().filter(|v| !v.is_null()).map(|v| v.to_text()).collect();
            Value::Text(parts.join(&sep))
        }
        "json_build_object" | "jsonb_build_object" => {
            if args.len() % 2 != 0 {
                return Err(err!(Semantic, "{name}() needs an even number of arguments"));
            }
            let mut m = serde_json::Map::new();
            for pair in args.chunks(2) {
                m.insert(pair[0].to_text(), pair[1].to_json());
            }
            Value::Json(serde_json::Value::Object(m))
        }
        "json_build_array" | "jsonb_build_array" => {
            Value::Json(serde_json::Value::Array(args.iter().map(|v| v.to_json()).collect()))
        }
        "to_json" | "to_jsonb" => {
            arity(name, &args, 1, 1)?;
            if args[0].is_null() { Value::Null } else { Value::Json(args[0].to_json()) }
        }
        _ if any_null => {
            // every remaining function is strict: NULL in, NULL out
            validate_builtin_arity(name, &args)?;
            Value::Null
        }
        "lower" => Value::Text(text_arg(&args[0]).to_lowercase()),
        "upper" => Value::Text(text_arg(&args[0]).to_uppercase()),
        "initcap" => {
            let s = text_arg(&args[0]);
            let mut out = String::with_capacity(s.len());
            let mut start = true;
            for c in s.chars() {
                if c.is_alphanumeric() {
                    if start {
                        out.extend(c.to_uppercase());
                    } else {
                        out.extend(c.to_lowercase());
                    }
                    start = false;
                } else {
                    out.push(c);
                    start = true;
                }
            }
            Value::Text(out)
        }
        "length" | "char_length" | "character_length" => {
            arity(name, &args, 1, 1)?;
            match &args[0] {
                Value::Bytes(b) => Value::Int(b.len() as i64),
                v => Value::Int(v.to_text().chars().count() as i64),
            }
        }
        "octet_length" => Value::Int(match &args[0] {
            Value::Bytes(b) => b.len(),
            v => v.to_text().len(),
        } as i64),
        "trim" | "btrim" | "ltrim" | "rtrim" => {
            arity(name, &args, 1, 2)?;
            let s = text_arg(&args[0]);
            let chars: Vec<char> = if args.len() == 2 { text_arg(&args[1]).chars().collect() } else { vec![' '] };
            let f = |c: char| chars.contains(&c);
            Value::Text(match name {
                "ltrim" => s.trim_start_matches(f).to_string(),
                "rtrim" => s.trim_end_matches(f).to_string(),
                _ => s.trim_matches(f).to_string(),
            })
        }
        "substr" | "substring" => {
            arity(name, &args, 2, 3)?;
            let chars: Vec<char> = text_arg(&args[0]).chars().collect();
            let start = int_arg(name, &args[1])?;
            let len = if args.len() == 3 { Some(int_arg(name, &args[2])?) } else { None };
            // SQL: 1-based, may start before 1
            let from = start - 1;
            let to = match len {
                Some(l) if l < 0 => return Err(err!(Semantic, "negative substring length not allowed")),
                Some(l) => from + l,
                None => chars.len() as i64,
            };
            let a = from.clamp(0, chars.len() as i64) as usize;
            let b = to.clamp(0, chars.len() as i64) as usize;
            Value::Text(if a < b { chars[a..b].iter().collect() } else { String::new() })
        }
        "replace" => {
            arity(name, &args, 3, 3)?;
            Value::Text(text_arg(&args[0]).replace(&text_arg(&args[1]), &text_arg(&args[2])))
        }
        "left" | "right" => {
            arity(name, &args, 2, 2)?;
            let chars: Vec<char> = text_arg(&args[0]).chars().collect();
            let n = int_arg(name, &args[1])?;
            let len = chars.len() as i64;
            let take = if n >= 0 { n.min(len) } else { (len + n).max(0) } as usize;
            Value::Text(if name == "left" {
                chars[..take].iter().collect()
            } else {
                chars[chars.len() - take..].iter().collect()
            })
        }
        "strpos" | "position" => {
            arity(name, &args, 2, 2)?;
            let (hay, needle) = if name == "strpos" {
                (text_arg(&args[0]), text_arg(&args[1]))
            } else {
                (text_arg(&args[1]), text_arg(&args[0]))
            };
            Value::Int(match hay.find(&needle) {
                Some(b) => hay[..b].chars().count() as i64 + 1,
                None => 0,
            })
        }
        "split_part" => {
            arity(name, &args, 3, 3)?;
            let s = text_arg(&args[0]);
            let d = text_arg(&args[1]);
            let n = int_arg(name, &args[2])?;
            let parts: Vec<&str> = if d.is_empty() { vec![s.as_str()] } else { s.split(d.as_str()).collect() };
            let idx = if n > 0 { n - 1 } else { parts.len() as i64 + n };
            Value::Text(parts.get(idx.max(0) as usize).filter(|_| idx >= 0).map(|s| s.to_string()).unwrap_or_default())
        }
        "starts_with" => Value::Bool(text_arg(&args[0]).starts_with(&text_arg(&args[1]))),
        "ends_with" => Value::Bool(text_arg(&args[0]).ends_with(&text_arg(&args[1]))),
        "reverse" => Value::Text(text_arg(&args[0]).chars().rev().collect()),
        "repeat" => {
            let n = int_arg(name, &args[1])?;
            if n > 1_000_000 {
                return Err(err!(Semantic, "repeat count too large"));
            }
            Value::Text(text_arg(&args[0]).repeat(n.max(0) as usize))
        }
        "lpad" | "rpad" => {
            arity(name, &args, 2, 3)?;
            let s: Vec<char> = text_arg(&args[0]).chars().collect();
            let n = int_arg(name, &args[1])?.max(0) as usize;
            let fill: Vec<char> = if args.len() == 3 { text_arg(&args[2]).chars().collect() } else { vec![' '] };
            if s.len() >= n || fill.is_empty() {
                return Ok(Value::Text(s[..n.min(s.len())].iter().collect()));
            }
            let pad: String = fill.iter().cycle().take(n - s.len()).collect();
            let s: String = s.into_iter().collect();
            Value::Text(if name == "lpad" { pad + &s } else { s + &pad })
        }
        "abs" => match &args[0] {
            Value::Int(i) => Value::Int(i.checked_abs().ok_or_else(|| err!(Type, "integer out of range"))?),
            Value::Decimal(d) => Value::Decimal(d.abs()),
            v => float_fn(v, f64::abs)?,
        },
        "sign" => match &args[0] {
            Value::Int(i) => Value::Int(i.signum()),
            v => float_fn(v, f64::signum)?,
        },
        "round" | "trunc" => {
            arity(name, &args, 1, 2)?;
            let places = if args.len() == 2 { int_arg(name, &args[1])? } else { 0 };
            match &args[0] {
                Value::Int(i) => Value::Int(*i),
                Value::Decimal(d) => {
                    let dp = places.max(0) as u32;
                    Value::Decimal(if name == "round" {
                        d.round_dp_with_strategy(dp, drix_core::RoundingStrategy::MidpointAwayFromZero)
                    } else {
                        d.trunc_with_scale(dp)
                    })
                }
                v => {
                    let x = v.as_f64().ok_or_else(|| err!(Type, "{name}() expects a number"))?;
                    let m = 10f64.powi(places as i32);
                    Value::Float(if name == "round" { (x * m).round() / m } else { (x * m).trunc() / m })
                }
            }
        }
        "floor" => match &args[0] {
            Value::Int(i) => Value::Int(*i),
            Value::Decimal(d) => Value::Decimal(d.floor()),
            v => float_fn(v, f64::floor)?,
        },
        "ceil" | "ceiling" => match &args[0] {
            Value::Int(i) => Value::Int(*i),
            Value::Decimal(d) => Value::Decimal(d.ceil()),
            v => float_fn(v, f64::ceil)?,
        },
        "sqrt" => float_fn(&args[0], f64::sqrt)?,
        "exp" => float_fn(&args[0], f64::exp)?,
        "ln" => float_fn(&args[0], f64::ln)?,
        "log" | "log10" => float_fn(&args[0], f64::log10)?,
        "power" | "pow" => {
            arity(name, &args, 2, 2)?;
            let x = args[0].as_f64().ok_or_else(|| err!(Type, "power() expects numbers"))?;
            let y = args[1].as_f64().ok_or_else(|| err!(Type, "power() expects numbers"))?;
            Value::Float(x.powf(y))
        }
        "mod" => {
            arity(name, &args, 2, 2)?;
            binary(BinaryOp::Mod, args[0].clone(), args[1].clone())?
        }
        "date_trunc" => {
            arity(name, &args, 2, 2)?;
            let field = text_arg(&args[0]).to_lowercase();
            let Some(t) = ts_of(&args[1])? else { return Ok(Value::Null) };
            Value::Timestamp(date_trunc(&field, t)?)
        }
        "date_part" => {
            arity(name, &args, 2, 2)?;
            let field = text_arg(&args[0]).to_lowercase();
            let Some(t) = ts_of(&args[1])? else { return Ok(Value::Null) };
            date_part(&field, t)?
        }
        "to_timestamp" => {
            arity(name, &args, 1, 1)?;
            let secs = args[0].as_f64().ok_or_else(|| err!(Type, "to_timestamp() expects seconds"))?;
            Value::Timestamp((secs * 1e6) as i64)
        }
        "json_typeof" | "jsonb_typeof" => match &args[0] {
            Value::Json(j) => Value::Text(
                match j {
                    serde_json::Value::Null => "null",
                    serde_json::Value::Bool(_) => "boolean",
                    serde_json::Value::Number(_) => "number",
                    serde_json::Value::String(_) => "string",
                    serde_json::Value::Array(_) => "array",
                    serde_json::Value::Object(_) => "object",
                }
                .into(),
            ),
            other => return Err(err!(Type, "{name}() expects JSON, got {}", other.type_label())),
        },
        "json_array_length" | "jsonb_array_length" => match args[0].cast_to(DataType::Json)? {
            Value::Json(serde_json::Value::Array(a)) => Value::Int(a.len() as i64),
            _ => return Err(err!(Type, "cannot get array length of a non-array")),
        },
        "md5_hex" => {
            let mut h: u64 = 0xcbf29ce484222325;
            for b in text_arg(&args[0]).bytes() {
                h ^= b as u64;
                h = h.wrapping_mul(0x100000001b3);
            }
            Value::Text(format!("{h:016x}"))
        }
        _ => return Err(err!(NotFound, "function {name}() does not exist")),
    })
}

fn validate_builtin_arity(name: &str, args: &[Value]) -> Result<()> {
    let (min, max) = match name {
        "lower" | "upper" | "initcap" | "length" | "char_length" | "character_length" | "octet_length" | "reverse"
        | "abs" | "sign" | "floor" | "ceil" | "ceiling" | "sqrt" | "exp" | "ln" | "log" | "log10" | "to_timestamp"
        | "json_typeof" | "jsonb_typeof" | "json_array_length" | "jsonb_array_length" | "md5_hex" => (1, 1),
        "trim" | "btrim" | "ltrim" | "rtrim" | "round" | "trunc" => (1, 2),
        "substr" | "substring" | "lpad" | "rpad" => (2, 3),
        "replace" | "split_part" => (3, 3),
        _ => (2, 2),
    };
    arity(name, args, min, max)
}

fn date_trunc(field: &str, t: i64) -> Result<i64> {
    let dt = timestamp_to_datetime(t).ok_or_else(|| err!(Type, "timestamp out of range"))?.naive_utc();
    let d = dt.date();
    let mk = |date: NaiveDate, time: NaiveTime| Utc.from_utc_datetime(&NaiveDateTime::new(date, time)).timestamp_micros();
    let midnight = NaiveTime::from_hms_opt(0, 0, 0).unwrap();
    Ok(match field {
        "microsecond" | "microseconds" => t,
        "millisecond" | "milliseconds" => t - t.rem_euclid(1000),
        "second" => t - t.rem_euclid(1_000_000),
        "minute" => t - t.rem_euclid(60_000_000),
        "hour" => t - t.rem_euclid(3_600_000_000),
        "day" => mk(d, midnight),
        "week" => {
            let back = d.weekday().num_days_from_monday() as i64;
            mk(d - chrono::Duration::days(back), midnight)
        }
        "month" => mk(NaiveDate::from_ymd_opt(d.year(), d.month(), 1).unwrap(), midnight),
        "quarter" => {
            let m = (d.month() - 1) / 3 * 3 + 1;
            mk(NaiveDate::from_ymd_opt(d.year(), m, 1).unwrap(), midnight)
        }
        "year" => mk(NaiveDate::from_ymd_opt(d.year(), 1, 1).unwrap(), midnight),
        "decade" => mk(NaiveDate::from_ymd_opt(d.year() - d.year().rem_euclid(10), 1, 1).unwrap(), midnight),
        _ => return Err(err!(Semantic, "unit \"{field}\" not recognized for date_trunc")),
    })
}

fn date_part(field: &str, t: i64) -> Result<Value> {
    let dt = timestamp_to_datetime(t).ok_or_else(|| err!(Type, "timestamp out of range"))?;
    Ok(match field {
        "epoch" => Value::Float(t as f64 / 1e6),
        "year" => Value::Int(dt.year() as i64),
        "quarter" => Value::Int(((dt.month() - 1) / 3 + 1) as i64),
        "month" => Value::Int(dt.month() as i64),
        "week" => Value::Int(dt.iso_week().week() as i64),
        "day" => Value::Int(dt.day() as i64),
        "dow" => Value::Int(dt.weekday().num_days_from_sunday() as i64),
        "isodow" => Value::Int(dt.weekday().number_from_monday() as i64),
        "doy" => Value::Int(dt.ordinal() as i64),
        "hour" => Value::Int(dt.hour() as i64),
        "minute" => Value::Int(dt.minute() as i64),
        "second" => Value::Float(dt.second() as f64 + (t.rem_euclid(1_000_000) as f64) / 1e6),
        "millisecond" | "milliseconds" => Value::Float(dt.second() as f64 * 1000.0 + (t.rem_euclid(1_000_000) as f64) / 1e3),
        _ => return Err(err!(Semantic, "unit \"{field}\" not recognized for date_part")),
    })
}
