//! Bound expressions and physical query plans.

use drix_core::{DataType, Row, Value};
use drix_sql::ast::BinaryOp;
use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

/// An expression whose column references have been resolved to row positions.
#[derive(Debug, Clone, PartialEq)]
pub enum BExpr {
    Lit(Value),
    /// Column of the current row.
    Col(usize),
    /// Column of an enclosing query's row: (levels up, 0 = nearest; index).
    Outer(usize, usize),
    /// Function parameter (1-based, like `$1`).
    Param(usize),
    Neg(Box<BExpr>),
    Not(Box<BExpr>),
    Bin(BinaryOp, Box<BExpr>, Box<BExpr>),
    IsNull(Box<BExpr>, bool),
    IsDistinct(Box<BExpr>, Box<BExpr>),
    InList(Box<BExpr>, Vec<BExpr>, bool),
    InSub(Box<BExpr>, Box<SubPlan>, bool),
    Exists(Box<SubPlan>, bool),
    ScalarSub(Box<SubPlan>),
    Between(Box<BExpr>, Box<BExpr>, Box<BExpr>, bool),
    Like { expr: Box<BExpr>, pattern: Box<BExpr>, negated: bool, ci: bool },
    Case { operand: Option<Box<BExpr>>, whens: Vec<(BExpr, BExpr)>, else_: Option<Box<BExpr>> },
    Cast(Box<BExpr>, DataType),
    Func(String, Vec<BExpr>),
    UserFunc(String, Vec<BExpr>),
    /// `DEFAULT` placeholder in INSERT/UPDATE.
    Default,
}

impl BExpr {
    pub fn and(self, other: BExpr) -> BExpr {
        BExpr::Bin(BinaryOp::And, Box::new(self), Box::new(other))
    }

    pub fn or(self, other: BExpr) -> BExpr {
        BExpr::Bin(BinaryOp::Or, Box::new(self), Box::new(other))
    }

    pub fn conjuncts(&self) -> Vec<&BExpr> {
        match self {
            BExpr::Bin(BinaryOp::And, l, r) => {
                let mut v = l.conjuncts();
                v.extend(r.conjuncts());
                v
            }
            e => vec![e],
        }
    }

    pub fn conjoin(mut items: Vec<BExpr>) -> Option<BExpr> {
        if items.is_empty() {
            return None;
        }
        let mut acc = items.remove(0);
        for e in items {
            acc = acc.and(e);
        }
        Some(acc)
    }

    /// Visit every node (not descending into sub-plans).
    pub fn walk(&self, f: &mut dyn FnMut(&BExpr)) {
        f(self);
        match self {
            BExpr::Neg(e) | BExpr::Not(e) | BExpr::IsNull(e, _) | BExpr::Cast(e, _) => e.walk(f),
            BExpr::Bin(_, l, r) | BExpr::IsDistinct(l, r) => {
                l.walk(f);
                r.walk(f);
            }
            BExpr::InList(e, list, _) => {
                e.walk(f);
                list.iter().for_each(|x| x.walk(f));
            }
            BExpr::InSub(e, _, _) => e.walk(f),
            BExpr::Between(a, b, c, _) => {
                a.walk(f);
                b.walk(f);
                c.walk(f);
            }
            BExpr::Like { expr, pattern, .. } => {
                expr.walk(f);
                pattern.walk(f);
            }
            BExpr::Case { operand, whens, else_ } => {
                if let Some(o) = operand {
                    o.walk(f);
                }
                for (w, t) in whens {
                    w.walk(f);
                    t.walk(f);
                }
                if let Some(e) = else_ {
                    e.walk(f);
                }
            }
            BExpr::Func(_, args) | BExpr::UserFunc(_, args) => args.iter().for_each(|x| x.walk(f)),
            _ => {}
        }
    }

    /// True if the expression references columns of the current row.
    pub fn uses_columns(&self) -> bool {
        let mut found = false;
        self.walk(&mut |e| {
            if matches!(e, BExpr::Col(_)) {
                found = true;
            }
        });
        found
    }

    pub fn has_subquery(&self) -> bool {
        let mut found = false;
        self.walk(&mut |e| {
            if matches!(e, BExpr::InSub(..) | BExpr::Exists(..) | BExpr::ScalarSub(..)) {
                found = true;
            }
        });
        found
    }

    pub fn has_volatile(&self) -> bool {
        let mut found = false;
        self.walk(&mut |e| {
            if let BExpr::Func(name, _) = e {
                if matches!(name.as_str(), "random" | "gen_random_uuid" | "gen_uuid" | "uuid" | "uuid_generate_v4") {
                    found = true;
                }
            }
        });
        found
    }

    /// Rewrite column indices (used for predicate push-down).
    pub fn remap(&self, f: &dyn Fn(usize) -> usize) -> BExpr {
        let b = |e: &BExpr| Box::new(e.remap(f));
        match self {
            BExpr::Col(i) => BExpr::Col(f(*i)),
            BExpr::Neg(e) => BExpr::Neg(b(e)),
            BExpr::Not(e) => BExpr::Not(b(e)),
            BExpr::Bin(op, l, r) => BExpr::Bin(*op, b(l), b(r)),
            BExpr::IsNull(e, n) => BExpr::IsNull(b(e), *n),
            BExpr::IsDistinct(l, r) => BExpr::IsDistinct(b(l), b(r)),
            BExpr::InList(e, l, n) => BExpr::InList(b(e), l.iter().map(|x| x.remap(f)).collect(), *n),
            BExpr::Between(a, l, h, n) => BExpr::Between(b(a), b(l), b(h), *n),
            BExpr::Like { expr, pattern, negated, ci } => {
                BExpr::Like { expr: b(expr), pattern: b(pattern), negated: *negated, ci: *ci }
            }
            BExpr::Case { operand, whens, else_ } => BExpr::Case {
                operand: operand.as_ref().map(|o| b(o)),
                whens: whens.iter().map(|(w, t)| (w.remap(f), t.remap(f))).collect(),
                else_: else_.as_ref().map(|e| b(e)),
            },
            BExpr::Cast(e, t) => BExpr::Cast(b(e), *t),
            BExpr::Func(n, a) => BExpr::Func(n.clone(), a.iter().map(|x| x.remap(f)).collect()),
            BExpr::UserFunc(n, a) => BExpr::UserFunc(n.clone(), a.iter().map(|x| x.remap(f)).collect()),
            other => other.clone(),
        }
    }

    /// Smallest and largest column index referenced, if any.
    pub fn column_range(&self) -> Option<(usize, usize)> {
        let mut r: Option<(usize, usize)> = None;
        self.walk(&mut |e| {
            if let BExpr::Col(i) = e {
                r = Some(match r {
                    None => (*i, *i),
                    Some((a, b)) => (a.min(*i), b.max(*i)),
                });
            }
        });
        r
    }
}

/// Cached result of an uncorrelated sub-query.
pub struct SubResult {
    pub rows: Vec<Row>,
    pub keys: HashSet<Vec<u8>>,
    pub has_null: bool,
}

#[derive(Default, Clone)]
pub struct SubCache(pub RefCell<Option<Rc<SubResult>>>);

impl std::fmt::Debug for SubCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SubCache")
    }
}

impl PartialEq for SubCache {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SubPlan {
    pub plan: Plan,
    pub correlated: bool,
    pub cache: SubCache,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JoinType {
    Inner,
    Left,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AggFunc {
    CountStar,
    Count,
    Sum,
    Avg,
    Min,
    Max,
    StringAgg,
    JsonAgg,
    BoolAnd,
    BoolOr,
}

impl AggFunc {
    pub fn from_name(name: &str) -> Option<AggFunc> {
        Some(match name {
            "count" => AggFunc::Count,
            "sum" => AggFunc::Sum,
            "avg" => AggFunc::Avg,
            "min" => AggFunc::Min,
            "max" => AggFunc::Max,
            "string_agg" | "group_concat" => AggFunc::StringAgg,
            "json_agg" | "jsonb_agg" | "array_agg" => AggFunc::JsonAgg,
            "bool_and" | "every" => AggFunc::BoolAnd,
            "bool_or" => AggFunc::BoolOr,
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            AggFunc::CountStar | AggFunc::Count => "count",
            AggFunc::Sum => "sum",
            AggFunc::Avg => "avg",
            AggFunc::Min => "min",
            AggFunc::Max => "max",
            AggFunc::StringAgg => "string_agg",
            AggFunc::JsonAgg => "json_agg",
            AggFunc::BoolAnd => "bool_and",
            AggFunc::BoolOr => "bool_or",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct AggCall {
    pub func: AggFunc,
    pub arg: Option<BExpr>,
    pub distinct: bool,
    /// Separator for string_agg.
    pub extra: Option<BExpr>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SortKey {
    pub expr: BExpr,
    pub desc: bool,
    pub nulls_first: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum IndexRange {
    /// Equality on a prefix of the index columns.
    Eq(Vec<BExpr>),
    /// `first_col IN (...)`
    In(Vec<BExpr>),
    /// Range on the first index column; bool = inclusive.
    Range { lower: Option<(BExpr, bool)>, upper: Option<(BExpr, bool)> },
}

#[derive(Debug, Clone, PartialEq)]
pub enum Plan {
    Scan { table: String, filter: Option<BExpr>, with_rowid: bool, limit: Option<usize> },
    IndexScan { table: String, index: String, range: IndexRange, filter: Option<BExpr>, with_rowid: bool, limit: Option<usize> },
    /// Literal rows (also used for SELECT without FROM: one empty row).
    Values { rows: Vec<Vec<BExpr>> },
    Filter { input: Box<Plan>, pred: BExpr },
    Project { input: Box<Plan>, exprs: Vec<BExpr> },
    Join { left: Box<Plan>, right: Box<Plan>, kind: JoinType, on: Option<BExpr>, keys: Vec<(BExpr, BExpr)>, left_width: usize, right_width: usize },
    Aggregate { input: Box<Plan>, group: Vec<BExpr>, aggs: Vec<AggCall> },
    Sort { input: Box<Plan>, keys: Vec<SortKey> },
    Limit { input: Box<Plan>, limit: Option<BExpr>, offset: Option<BExpr> },
    Distinct { input: Box<Plan> },
}

#[derive(Debug, Clone, PartialEq)]
pub struct OutCol {
    pub name: String,
    pub table: Option<String>,
    pub ty: Option<DataType>,
}

#[derive(Debug, Clone)]
pub struct Planned {
    pub plan: Plan,
    pub cols: Vec<OutCol>,
}
