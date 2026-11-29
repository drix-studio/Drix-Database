//! Recursive-descent parser with a Pratt expression parser.

use crate::ast::*;
use crate::lexer::{is_reserved, syntax, tokenize, Tok, Token};
use drix_core::Result;

/// A parsed statement together with its source text.
#[derive(Debug, Clone)]
pub struct ParsedStatement {
    pub statement: Statement,
    pub sql: String,
}

/// Parse a script of one or more `;`-separated statements.
pub fn parse(sql: &str) -> Result<Vec<Statement>> {
    Ok(parse_script(sql)?.into_iter().map(|p| p.statement).collect())
}

pub fn parse_script(sql: &str) -> Result<Vec<ParsedStatement>> {
    let mut p = Parser::new(sql)?;
    let mut out = Vec::new();
    loop {
        while p.eat(&Tok::Semicolon) {}
        if p.peek() == &Tok::Eof {
            break;
        }
        let start = p.toks[p.pos].pos;
        let statement = p.statement()?;
        let end = p.toks[p.pos].pos;
        if !p.eat(&Tok::Semicolon) && p.peek() != &Tok::Eof {
            return Err(p.error(&format!("expected ';' or end of input, found {}", p.peek().describe())));
        }
        out.push(ParsedStatement { statement, sql: sql[start..end].trim().to_string() });
    }
    Ok(out)
}

/// Parse a single statement.
pub fn parse_one(sql: &str) -> Result<Statement> {
    let mut v = parse(sql)?;
    match v.len() {
        1 => Ok(v.remove(0)),
        0 => Err(drix_core::err!(Syntax, "empty statement")),
        _ => Err(drix_core::err!(Syntax, "expected a single statement")),
    }
}

/// Parse a standalone expression (used for stored defaults, checks and policies).
pub fn parse_expr(sql: &str) -> Result<Expr> {
    let mut p = Parser::new(sql)?;
    let e = p.expr()?;
    if p.peek() != &Tok::Eof {
        return Err(p.error(&format!("unexpected {} after expression", p.peek().describe())));
    }
    Ok(e)
}

/// Parse a standalone query.
pub fn parse_query(sql: &str) -> Result<Query> {
    let mut p = Parser::new(sql)?;
    let q = p.query()?;
    p.eat(&Tok::Semicolon);
    if p.peek() != &Tok::Eof {
        return Err(p.error(&format!("unexpected {} after query", p.peek().describe())));
    }
    Ok(q)
}

struct Parser<'a> {
    src: &'a str,
    toks: Vec<Token>,
    pos: usize,
}

const P_OR: u8 = 1;
const P_AND: u8 = 2;
const P_NOT: u8 = 3;
const P_CMP: u8 = 4;
const P_OTHER: u8 = 6;
const P_ADD: u8 = 7;
const P_MUL: u8 = 8;
const P_UNARY: u8 = 9;
const P_CAST: u8 = 10;

impl<'a> Parser<'a> {
    fn new(src: &'a str) -> Result<Self> {
        Ok(Parser { src, toks: tokenize(src)?, pos: 0 })
    }

    // ---------- token helpers ----------

    fn peek(&self) -> &Tok {
        &self.toks[self.pos].tok
    }

    fn peek_at(&self, n: usize) -> &Tok {
        &self.toks[(self.pos + n).min(self.toks.len() - 1)].tok
    }

    fn advance(&mut self) -> Tok {
        let t = self.toks[self.pos].tok.clone();
        if self.pos < self.toks.len() - 1 {
            self.pos += 1;
        }
        t
    }

    fn error(&self, msg: &str) -> drix_core::DrixError {
        syntax(self.src, self.toks[self.pos].pos, msg)
    }

    fn is_kw(&self, w: &str) -> bool {
        matches!(self.peek(), Tok::Word(x) if x == w)
    }

    fn is_kw_at(&self, n: usize, w: &str) -> bool {
        matches!(self.peek_at(n), Tok::Word(x) if x == w)
    }

    fn eat_kw(&mut self, w: &str) -> bool {
        if self.is_kw(w) {
            self.advance();
            true
        } else {
            false
        }
    }

    fn eat_kws(&mut self, ws: &[&str]) -> bool {
        for (i, w) in ws.iter().enumerate() {
            if !self.is_kw_at(i, w) {
                return false;
            }
        }
        for _ in ws {
            self.advance();
        }
        true
    }

    fn expect_kw(&mut self, w: &str) -> Result<()> {
        if self.eat_kw(w) {
            Ok(())
        } else {
            Err(self.error(&format!("expected {}, found {}", w.to_uppercase(), self.peek().describe())))
        }
    }

    fn eat(&mut self, t: &Tok) -> bool {
        if self.peek() == t {
            self.advance();
            true
        } else {
            false
        }
    }

    fn expect(&mut self, t: &Tok) -> Result<()> {
        if self.eat(t) {
            Ok(())
        } else {
            Err(self.error(&format!("expected {}, found {}", t.describe(), self.peek().describe())))
        }
    }

    fn ident(&mut self) -> Result<String> {
        match self.peek().clone() {
            Tok::Word(w) if !is_reserved(&w) => {
                self.advance();
                Ok(w)
            }
            Tok::QuotedIdent(w) => {
                self.advance();
                Ok(w)
            }
            other => Err(self.error(&format!("expected an identifier, found {}", other.describe()))),
        }
    }

    /// Identifier that may be a reserved word (for contexts that can't be ambiguous).
    fn any_ident(&mut self) -> Result<String> {
        match self.peek().clone() {
            Tok::Word(w) | Tok::QuotedIdent(w) => {
                self.advance();
                Ok(w)
            }
            other => Err(self.error(&format!("expected an identifier, found {}", other.describe()))),
        }
    }

    /// Possibly schema-qualified object name; the schema (e.g. `public.`) is dropped.
    fn object_name(&mut self) -> Result<String> {
        let mut name = self.ident()?;
        while self.eat(&Tok::Dot) {
            name = self.any_ident()?;
        }
        Ok(name)
    }

    fn ident_list(&mut self) -> Result<Vec<String>> {
        let mut v = vec![self.ident()?];
        while self.eat(&Tok::Comma) {
            v.push(self.ident()?);
        }
        Ok(v)
    }

    fn paren_ident_list(&mut self) -> Result<Vec<String>> {
        self.expect(&Tok::LParen)?;
        let v = self.ident_list()?;
        self.expect(&Tok::RParen)?;
        Ok(v)
    }

    fn string(&mut self) -> Result<String> {
        match self.advance() {
            Tok::Str(s) => Ok(s),
            other => {
                self.pos -= 1;
                Err(self.error(&format!("expected a string, found {}", other.describe())))
            }
        }
    }

    fn if_not_exists(&mut self) -> bool {
        self.eat_kws(&["if", "not", "exists"])
    }

    fn if_exists(&mut self) -> bool {
        self.eat_kws(&["if", "exists"])
    }

    // ---------- statements ----------

    fn statement(&mut self) -> Result<Statement> {
        let w = match self.peek() {
            Tok::Word(w) => w.clone(),
            Tok::LParen => return Ok(Statement::Select(Box::new(self.query()?))),
            other => return Err(self.error(&format!("expected a statement, found {}", other.describe()))),
        };
        match w.as_str() {
            "select" => Ok(Statement::Select(Box::new(self.query()?))),
            "insert" => self.insert(),
            "update" => self.update(),
            "delete" => self.delete(),
            "create" => self.create(),
            "drop" => self.drop(),
            "alter" => self.alter(),
            "truncate" => {
                self.advance();
                self.eat_kw("table");
                Ok(Statement::TruncateTable { table: self.object_name()? })
            }
            "begin" => {
                self.advance();
                let _ = self.eat_kw("transaction") || self.eat_kw("work");
                Ok(Statement::Begin)
            }
            "start" => {
                self.advance();
                self.expect_kw("transaction")?;
                Ok(Statement::Begin)
            }
            "commit" | "end" => {
                self.advance();
                let _ = self.eat_kw("transaction") || self.eat_kw("work");
                Ok(Statement::Commit)
            }
            "rollback" | "abort" => {
                self.advance();
                let _ = self.eat_kw("transaction") || self.eat_kw("work");
                Ok(Statement::Rollback)
            }
            "explain" => {
                self.advance();
                let analyze = self.eat_kw("analyze") || self.eat_kw("analyse");
                let inner = self.statement()?;
                Ok(Statement::Explain { analyze, statement: Box::new(inner) })
            }
            "grant" => self.grant(true),
            "revoke" => self.grant(false),
            "show" => {
                self.advance();
                self.expect_kw("tables")?;
                Ok(Statement::ShowTables)
            }
            "vacuum" => {
                self.advance();
                let table = if matches!(self.peek(), Tok::Word(_) | Tok::QuotedIdent(_)) {
                    Some(self.object_name()?)
                } else {
                    None
                };
                Ok(Statement::Vacuum { table })
            }
            "with" => Err(self.error("WITH (common table expressions) is not supported yet")),
            _ => Err(self.error(&format!("unknown statement '{}'", w.to_uppercase()))),
        }
    }

    fn create(&mut self) -> Result<Statement> {
        self.expect_kw("create")?;
        let or_replace = self.eat_kws(&["or", "replace"]);
        if self.eat_kw("table") {
            return self.create_table();
        }
        if self.is_kw("unique") || self.is_kw("index") {
            let unique = self.eat_kw("unique");
            self.expect_kw("index")?;
            return self.create_index(unique);
        }
        if self.eat_kw("function") {
            return self.create_function(or_replace);
        }
        if self.eat_kw("policy") {
            return self.create_policy(or_replace);
        }
        if self.is_kw("user") || self.is_kw("role") {
            let is_user = self.advance() == Tok::Word("user".into());
            let if_not_exists = self.if_not_exists();
            let name = self.ident()?;
            let mut spec = RoleSpec { name, is_user, if_not_exists, ..Default::default() };
            self.role_options(&mut spec)?;
            return Ok(Statement::CreateRole(spec));
        }
        Err(self.error(&format!("expected TABLE, INDEX, FUNCTION, POLICY, USER or ROLE, found {}", self.peek().describe())))
    }

    fn role_options(&mut self, spec: &mut RoleSpec) -> Result<()> {
        self.eat_kw("with");
        loop {
            if self.eat_kw("password") {
                spec.password = Some(self.string()?);
            } else if self.eat_kw("superuser") {
                spec.superuser = Some(true);
            } else if self.eat_kw("nosuperuser") {
                spec.superuser = Some(false);
            } else if self.eat_kw("bypassrls") {
                spec.bypass_rls = Some(true);
            } else if self.eat_kw("nobypassrls") {
                spec.bypass_rls = Some(false);
            } else if self.eat_kw("login") {
                spec.login = Some(true);
            } else if self.eat_kw("nologin") {
                spec.login = Some(false);
            } else if self.eat_kws(&["in", "role"]) || self.eat_kws(&["in", "group"]) {
                spec.in_roles.extend(self.ident_list()?);
            } else {
                return Ok(());
            }
        }
    }

    fn type_name(&mut self) -> Result<TypeName> {
        let mut name = self.any_ident()?;
        if name == "double" && self.eat_kw("precision") {
            name = "double precision".into();
        }
        if name == "character" && self.eat_kw("varying") {
            name = "character varying".into();
        }
        let mut modifiers = Vec::new();
        if self.eat(&Tok::LParen) {
            loop {
                match self.advance() {
                    Tok::Number(n) => modifiers.push(n.parse().map_err(|_| self.error("bad type modifier"))?),
                    _ => return Err(self.error("expected a number in type modifier")),
                }
                if !self.eat(&Tok::Comma) {
                    break;
                }
            }
            self.expect(&Tok::RParen)?;
        }
        if (name == "timestamp" || name == "time")
            && (self.eat_kws(&["with", "time", "zone"]) || self.eat_kws(&["without", "time", "zone"]))
        {}
        Ok(TypeName { name, modifiers })
    }

    fn ref_action(&mut self) -> Result<RefAction> {
        if self.eat_kw("cascade") {
            Ok(RefAction::Cascade)
        } else if self.eat_kw("restrict") {
            Ok(RefAction::Restrict)
        } else if self.eat_kws(&["set", "null"]) {
            Ok(RefAction::SetNull)
        } else if self.eat_kws(&["no", "action"]) {
            Ok(RefAction::NoAction)
        } else {
            Err(self.error("expected CASCADE, RESTRICT, SET NULL or NO ACTION"))
        }
    }

    fn references(&mut self) -> Result<ForeignKeySpec> {
        let table = self.object_name()?;
        let columns = if self.peek() == &Tok::LParen { self.paren_ident_list()? } else { vec![] };
        let mut on_delete = RefAction::NoAction;
        loop {
            if self.eat_kws(&["on", "delete"]) {
                on_delete = self.ref_action()?;
            } else if self.eat_kws(&["on", "update"]) {
                self.ref_action()?; // accepted, updates of referenced keys are restricted
            } else {
                break;
            }
        }
        Ok(ForeignKeySpec { table, columns, on_delete })
    }

    fn column_spec(&mut self) -> Result<ColumnSpec> {
        let name = self.ident()?;
        let ty = self.type_name()?;
        let mut c = ColumnSpec {
            name,
            ty,
            not_null: false,
            primary_key: false,
            unique: false,
            default: None,
            check: None,
            references: None,
        };
        loop {
            if self.eat_kw("constraint") {
                self.ident()?;
            } else if self.eat_kws(&["not", "null"]) {
                c.not_null = true;
            } else if self.eat_kw("null") {
                c.not_null = false;
            } else if self.eat_kws(&["primary", "key"]) {
                c.primary_key = true;
                c.not_null = true;
            } else if self.eat_kw("unique") {
                c.unique = true;
            } else if self.eat_kw("default") {
                c.default = Some(self.expr_bp(P_CMP + 1)?);
            } else if self.eat_kw("check") {
                self.expect(&Tok::LParen)?;
                c.check = Some(self.expr()?);
                self.expect(&Tok::RParen)?;
            } else if self.eat_kw("references") {
                c.references = Some(self.references()?);
            } else {
                break;
            }
        }
        Ok(c)
    }

    fn create_table(&mut self) -> Result<Statement> {
        let if_not_exists = self.if_not_exists();
        let name = self.object_name()?;
        self.expect(&Tok::LParen)?;
        let mut columns = Vec::new();
        let mut constraints = Vec::new();
        loop {
            if self.eat_kw("constraint") {
                self.ident()?;
            }
            if self.eat_kws(&["primary", "key"]) {
                constraints.push(TableConstraint::PrimaryKey(self.paren_ident_list()?));
            } else if self.eat_kw("unique") {
                constraints.push(TableConstraint::Unique(self.paren_ident_list()?));
            } else if self.eat_kw("check") {
                self.expect(&Tok::LParen)?;
                constraints.push(TableConstraint::Check(self.expr()?));
                self.expect(&Tok::RParen)?;
            } else if self.eat_kws(&["foreign", "key"]) {
                let cols = self.paren_ident_list()?;
                self.expect_kw("references")?;
                let spec = self.references()?;
                constraints.push(TableConstraint::ForeignKey { columns: cols, spec });
            } else {
                columns.push(self.column_spec()?);
            }
            if !self.eat(&Tok::Comma) {
                break;
            }
        }
        self.expect(&Tok::RParen)?;
        Ok(Statement::CreateTable(CreateTable { name, if_not_exists, columns, constraints }))
    }

    fn create_index(&mut self, unique: bool) -> Result<Statement> {
        let if_not_exists = self.if_not_exists();
        let name = if self.is_kw("on") { None } else { Some(self.ident()?) };
        self.expect_kw("on")?;
        let table = self.object_name()?;
        if self.eat_kw("using") {
            self.any_ident()?; // e.g. USING btree
        }
        self.expect(&Tok::LParen)?;
        let mut columns = Vec::new();
        loop {
            columns.push(self.ident()?);
            let _ = self.eat_kw("asc") || self.eat_kw("desc");
            if !self.eat(&Tok::Comma) {
                break;
            }
        }
        self.expect(&Tok::RParen)?;
        let name = name.unwrap_or_else(|| format!("{}_{}_idx", table, columns.join("_")));
        Ok(Statement::CreateIndex(CreateIndex { name, table, columns, unique, if_not_exists }))
    }

    fn create_function(&mut self, or_replace: bool) -> Result<Statement> {
        let name = self.object_name()?;
        self.expect(&Tok::LParen)?;
        let mut params = Vec::new();
        if !self.eat(&Tok::RParen) {
            loop {
                self.eat_kw("in");
                // either "name type" or just "type"
                let is_named = matches!(self.peek_at(1), Tok::Word(_) | Tok::QuotedIdent(_));
                let pname = if is_named { self.ident()? } else { format!("${}", params.len() + 1) };
                let ty = self.type_name()?;
                params.push((pname, ty));
                if !self.eat(&Tok::Comma) {
                    break;
                }
            }
            self.expect(&Tok::RParen)?;
        }
        self.expect_kw("returns")?;
        let returns = self.type_name()?;
        let mut f = CreateFunction {
            name,
            or_replace,
            params,
            returns,
            language: "sql".into(),
            body: String::new(),
            volatility: Volatility::Volatile,
            security_definer: false,
        };
        let mut has_body = false;
        loop {
            if self.eat_kw("language") {
                f.language = self.any_ident()?;
            } else if self.eat_kw("immutable") {
                f.volatility = Volatility::Immutable;
            } else if self.eat_kw("stable") {
                f.volatility = Volatility::Stable;
            } else if self.eat_kw("volatile") {
                f.volatility = Volatility::Volatile;
            } else if self.eat_kws(&["security", "definer"]) {
                f.security_definer = true;
            } else if self.eat_kws(&["security", "invoker"]) {
                f.security_definer = false;
            } else if self.eat_kw("strict") || self.eat_kws(&["returns", "null", "on", "null", "input"]) {
            } else if self.eat_kw("as") {
                f.body = self.string()?;
                has_body = true;
            } else if self.eat_kw("return") {
                let e = self.expr()?;
                f.body = format!("SELECT {e}");
                has_body = true;
            } else {
                break;
            }
        }
        if !has_body {
            return Err(self.error("expected AS $$ ... $$ or RETURN <expression> in CREATE FUNCTION"));
        }
        if f.language != "sql" {
            return Err(self.error(&format!("unsupported function language '{}', only 'sql' is supported", f.language)));
        }
        Ok(Statement::CreateFunction(f))
    }

    fn create_policy(&mut self, or_replace: bool) -> Result<Statement> {
        let name = self.ident()?;
        self.expect_kw("on")?;
        let table = self.object_name()?;
        if self.eat_kw("as") {
            if self.eat_kw("restrictive") {
                return Err(self.error("RESTRICTIVE policies are not supported yet; policies are permissive"));
            }
            self.expect_kw("permissive")?;
        }
        let mut command = PolicyCommand::All;
        if self.eat_kw("for") {
            command = match self.advance() {
                Tok::Word(w) if w == "all" => PolicyCommand::All,
                Tok::Word(w) if w == "select" => PolicyCommand::Select,
                Tok::Word(w) if w == "insert" => PolicyCommand::Insert,
                Tok::Word(w) if w == "update" => PolicyCommand::Update,
                Tok::Word(w) if w == "delete" => PolicyCommand::Delete,
                _ => {
                    self.pos -= 1;
                    return Err(self.error("expected ALL, SELECT, INSERT, UPDATE or DELETE"));
                }
            };
        }
        let mut roles = Vec::new();
        if self.eat_kw("to") {
            loop {
                roles.push(self.any_ident()?);
                if !self.eat(&Tok::Comma) {
                    break;
                }
            }
        }
        let mut using = None;
        let mut with_check = None;
        if self.eat_kw("using") {
            self.expect(&Tok::LParen)?;
            using = Some(self.expr()?);
            self.expect(&Tok::RParen)?;
        }
        if self.eat_kws(&["with", "check"]) {
            self.expect(&Tok::LParen)?;
            with_check = Some(self.expr()?);
            self.expect(&Tok::RParen)?;
        }
        if roles.is_empty() {
            roles.push("public".into());
        }
        Ok(Statement::CreatePolicy(CreatePolicy { name, table, command, roles, using, with_check, or_replace }))
    }

    fn drop(&mut self) -> Result<Statement> {
        self.expect_kw("drop")?;
        if self.eat_kw("table") {
            let if_exists = self.if_exists();
            let mut names = vec![self.object_name()?];
            while self.eat(&Tok::Comma) {
                names.push(self.object_name()?);
            }
            let _ = self.eat_kw("cascade") || self.eat_kw("restrict");
            return Ok(Statement::DropTable { names, if_exists });
        }
        if self.eat_kw("index") {
            let if_exists = self.if_exists();
            return Ok(Statement::DropIndex { name: self.object_name()?, if_exists });
        }
        if self.eat_kw("function") {
            let if_exists = self.if_exists();
            let name = self.object_name()?;
            if self.eat(&Tok::LParen) {
                while !self.eat(&Tok::RParen) {
                    if self.peek() == &Tok::Eof {
                        return Err(self.error("unterminated argument list"));
                    }
                    self.advance();
                }
            }
            return Ok(Statement::DropFunction { name, if_exists });
        }
        if self.eat_kw("policy") {
            let if_exists = self.if_exists();
            let name = self.ident()?;
            self.expect_kw("on")?;
            let table = self.object_name()?;
            return Ok(Statement::DropPolicy { name, table, if_exists });
        }
        if self.eat_kw("user") || self.eat_kw("role") {
            let if_exists = self.if_exists();
            return Ok(Statement::DropRole { name: self.ident()?, if_exists });
        }
        Err(self.error("expected TABLE, INDEX, FUNCTION, POLICY, USER or ROLE after DROP"))
    }

    fn alter(&mut self) -> Result<Statement> {
        self.expect_kw("alter")?;
        if self.is_kw("user") || self.is_kw("role") {
            let is_user = self.advance() == Tok::Word("user".into());
            let name = self.ident()?;
            let mut spec = RoleSpec { name, is_user, ..Default::default() };
            self.role_options(&mut spec)?;
            return Ok(Statement::AlterRole(spec));
        }
        self.expect_kw("table")?;
        let table = self.object_name()?;
        let op = if self.eat_kw("add") {
            self.eat_kw("column");
            self.if_not_exists();
            AlterOp::AddColumn(self.column_spec()?)
        } else if self.eat_kw("drop") {
            self.eat_kw("column");
            let if_exists = self.if_exists();
            AlterOp::DropColumn { name: self.ident()?, if_exists }
        } else if self.eat_kw("rename") {
            if self.eat_kw("to") {
                AlterOp::RenameTable(self.ident()?)
            } else {
                self.eat_kw("column");
                let from = self.ident()?;
                self.expect_kw("to")?;
                AlterOp::RenameColumn { from, to: self.ident()? }
            }
        } else if self.eat_kws(&["enable", "row", "level", "security"]) {
            AlterOp::EnableRls
        } else if self.eat_kws(&["disable", "row", "level", "security"]) {
            AlterOp::DisableRls
        } else if self.eat_kws(&["force", "row", "level", "security"]) {
            AlterOp::EnableRls
        } else {
            return Err(self.error("expected ADD, DROP, RENAME, ENABLE or DISABLE"));
        };
        Ok(Statement::AlterTable { table, op })
    }

    fn privilege(&mut self) -> Result<Vec<Privilege>> {
        if self.eat_kw("all") {
            self.eat_kw("privileges");
            return Ok(Privilege::ALL.to_vec());
        }
        let mut v = Vec::new();
        loop {
            let p = match self.advance() {
                Tok::Word(w) if w == "select" => Privilege::Select,
                Tok::Word(w) if w == "insert" => Privilege::Insert,
                Tok::Word(w) if w == "update" => Privilege::Update,
                Tok::Word(w) if w == "delete" => Privilege::Delete,
                _ => {
                    self.pos -= 1;
                    return Err(self.error("expected SELECT, INSERT, UPDATE, DELETE or ALL"));
                }
            };
            v.push(p);
            if !self.eat(&Tok::Comma) {
                return Ok(v);
            }
        }
    }

    fn grant(&mut self, is_grant: bool) -> Result<Statement> {
        self.advance();
        let is_priv = ["select", "insert", "update", "delete", "all"].iter().any(|w| self.is_kw(w));
        if !is_priv {
            let role = self.ident()?;
            if is_grant {
                self.expect_kw("to")?;
            } else {
                self.expect_kw("from")?;
            }
            let users = self.ident_list()?;
            return Ok(if is_grant {
                Statement::GrantRole { role, to: users }
            } else {
                Statement::RevokeRole { role, from: users }
            });
        }
        let privileges = self.privilege()?;
        self.expect_kw("on")?;
        let mut tables = Vec::new();
        let mut all_tables = false;
        if self.eat_kws(&["all", "tables"]) {
            all_tables = true;
            if self.eat_kws(&["in", "schema"]) {
                self.ident()?;
            }
        } else {
            self.eat_kw("table");
            tables.push(self.object_name()?);
            while self.eat(&Tok::Comma) {
                tables.push(self.object_name()?);
            }
        }
        if is_grant {
            self.expect_kw("to")?;
        } else {
            self.expect_kw("from")?;
        }
        let mut roles = Vec::new();
        loop {
            roles.push(self.any_ident()?);
            if !self.eat(&Tok::Comma) {
                break;
            }
        }
        let g = Grant { privileges, tables, all_tables, roles };
        Ok(if is_grant { Statement::Grant(g) } else { Statement::Revoke(g) })
    }

    fn returning(&mut self) -> Result<Vec<SelectItem>> {
        if self.eat_kw("returning") {
            self.select_list()
        } else {
            Ok(Vec::new())
        }
    }

    fn insert(&mut self) -> Result<Statement> {
        self.expect_kw("insert")?;
        self.expect_kw("into")?;
        let table = self.object_name()?;
        let columns = if self.peek() == &Tok::LParen && !self.is_kw_at(1, "select") {
            self.paren_ident_list()?
        } else {
            Vec::new()
        };
        let source = if self.eat_kw("values") {
            let mut rows = Vec::new();
            loop {
                self.expect(&Tok::LParen)?;
                let mut row = Vec::new();
                if !self.eat(&Tok::RParen) {
                    loop {
                        row.push(self.expr()?);
                        if !self.eat(&Tok::Comma) {
                            break;
                        }
                    }
                    self.expect(&Tok::RParen)?;
                }
                rows.push(row);
                if !self.eat(&Tok::Comma) {
                    break;
                }
            }
            InsertSource::Values(rows)
        } else if self.eat_kws(&["default", "values"]) {
            InsertSource::DefaultValues
        } else {
            InsertSource::Query(Box::new(self.query()?))
        };
        let mut on_conflict = None;
        if self.eat_kws(&["on", "conflict"]) {
            let columns = if self.peek() == &Tok::LParen { self.paren_ident_list()? } else { Vec::new() };
            self.expect_kw("do")?;
            if self.eat_kw("nothing") {
                on_conflict = Some(OnConflict { columns, update: None, update_where: None });
            } else {
                self.expect_kw("update")?;
                self.expect_kw("set")?;
                let assignments = self.assignments()?;
                let update_where = if self.eat_kw("where") { Some(self.expr()?) } else { None };
                on_conflict = Some(OnConflict { columns, update: Some(assignments), update_where });
            }
        }
        let returning = self.returning()?;
        Ok(Statement::Insert(Insert { table, columns, source, on_conflict, returning }))
    }

    fn assignments(&mut self) -> Result<Vec<(String, Expr)>> {
        let mut v = Vec::new();
        loop {
            let col = self.ident()?;
            self.expect(&Tok::Eq)?;
            let e = if self.eat_kw("default") { Expr::Function { name: "__default".into(), args: vec![], distinct: false, star: false } } else { self.expr()? };
            v.push((col, e));
            if !self.eat(&Tok::Comma) {
                return Ok(v);
            }
        }
    }

    fn opt_alias(&mut self) -> Result<Option<String>> {
        if self.eat_kw("as") {
            return Ok(Some(self.ident()?));
        }
        match self.peek() {
            Tok::Word(w) if !is_reserved(w) && !matches!(w.as_str(), "set" | "where" | "returning" | "on") => {
                Ok(Some(self.ident()?))
            }
            Tok::QuotedIdent(_) => Ok(Some(self.ident()?)),
            _ => Ok(None),
        }
    }

    fn update(&mut self) -> Result<Statement> {
        self.expect_kw("update")?;
        let table = self.object_name()?;
        let alias = self.opt_alias()?;
        self.expect_kw("set")?;
        let assignments = self.assignments()?;
        let selection = if self.eat_kw("where") { Some(self.expr()?) } else { None };
        let returning = self.returning()?;
        Ok(Statement::Update(Update { table, alias, assignments, selection, returning }))
    }

    fn delete(&mut self) -> Result<Statement> {
        self.expect_kw("delete")?;
        self.expect_kw("from")?;
        let table = self.object_name()?;
        let alias = self.opt_alias()?;
        let selection = if self.eat_kw("where") { Some(self.expr()?) } else { None };
        let returning = self.returning()?;
        Ok(Statement::Delete(Delete { table, alias, selection, returning }))
    }

    // ---------- queries ----------

    fn query(&mut self) -> Result<Query> {
        if self.eat(&Tok::LParen) {
            let q = self.query()?;
            self.expect(&Tok::RParen)?;
            return Ok(q);
        }
        self.expect_kw("select")?;
        let distinct = self.eat_kw("distinct");
        if !distinct {
            self.eat_kw("all");
        }
        let projection = self.select_list()?;
        let from = if self.eat_kw("from") { Some(self.from_item()?) } else { None };
        let selection = if self.eat_kw("where") { Some(self.expr()?) } else { None };
        let mut group_by = Vec::new();
        if self.eat_kws(&["group", "by"]) {
            loop {
                group_by.push(self.expr()?);
                if !self.eat(&Tok::Comma) {
                    break;
                }
            }
        }
        let having = if self.eat_kw("having") { Some(self.expr()?) } else { None };
        if self.is_kw("union") || self.is_kw("intersect") || self.is_kw("except") {
            return Err(self.error("UNION / INTERSECT / EXCEPT are not supported yet"));
        }
        let mut order_by = Vec::new();
        if self.eat_kws(&["order", "by"]) {
            loop {
                let expr = self.expr()?;
                let desc = if self.eat_kw("desc") {
                    true
                } else {
                    self.eat_kw("asc");
                    false
                };
                let nulls_first = if self.eat_kws(&["nulls", "first"]) {
                    Some(true)
                } else if self.eat_kws(&["nulls", "last"]) {
                    Some(false)
                } else {
                    None
                };
                order_by.push(OrderItem { expr, desc, nulls_first });
                if !self.eat(&Tok::Comma) {
                    break;
                }
            }
        }
        let mut limit = None;
        let mut offset = None;
        loop {
            if self.eat_kw("limit") {
                if !self.eat_kw("all") {
                    limit = Some(self.expr()?);
                }
            } else if self.eat_kw("offset") {
                offset = Some(self.expr()?);
                let _ = self.eat_kw("rows") || self.eat_kw("row");
            } else {
                break;
            }
        }
        Ok(Query { distinct, projection, from, selection, group_by, having, order_by, limit, offset })
    }

    fn select_list(&mut self) -> Result<Vec<SelectItem>> {
        let mut items = Vec::new();
        loop {
            if self.eat(&Tok::Star) {
                items.push(SelectItem::Wildcard);
            } else if matches!(self.peek(), Tok::Word(_) | Tok::QuotedIdent(_))
                && self.peek_at(1) == &Tok::Dot
                && self.peek_at(2) == &Tok::Star
            {
                let t = self.any_ident()?;
                self.advance();
                self.advance();
                items.push(SelectItem::QualifiedWildcard(t));
            } else {
                let expr = self.expr()?;
                let alias = if self.eat_kw("as") {
                    Some(self.any_ident()?)
                } else {
                    match self.peek() {
                        Tok::Word(w) if !is_reserved(w) => Some(self.ident()?),
                        Tok::QuotedIdent(_) => Some(self.ident()?),
                        _ => None,
                    }
                };
                items.push(SelectItem::Expr { expr, alias });
            }
            if !self.eat(&Tok::Comma) {
                return Ok(items);
            }
        }
    }

    fn table_ref(&mut self) -> Result<FromItem> {
        if self.peek() == &Tok::LParen {
            self.advance();
            let q = self.query()?;
            self.expect(&Tok::RParen)?;
            self.eat_kw("as");
            let alias = self.ident().map_err(|_| self.error("a subquery in FROM needs an alias"))?;
            return Ok(FromItem::Subquery { query: Box::new(q), alias });
        }
        let name = self.object_name()?;
        let alias = if self.eat_kw("as") {
            Some(self.ident()?)
        } else {
            match self.peek() {
                Tok::Word(w) if !is_reserved(w) => Some(self.ident()?),
                Tok::QuotedIdent(_) => Some(self.ident()?),
                _ => None,
            }
        };
        Ok(FromItem::Table { name, alias })
    }

    fn from_item(&mut self) -> Result<FromItem> {
        let mut left = self.table_ref()?;
        loop {
            let kind = if self.eat(&Tok::Comma) {
                let right = self.table_ref()?;
                left = FromItem::Join { left: Box::new(left), right: Box::new(right), kind: JoinKind::Cross, on: None };
                continue;
            } else if self.eat_kw("join") || self.eat_kws(&["inner", "join"]) {
                JoinKind::Inner
            } else if self.eat_kws(&["left", "join"]) || self.eat_kws(&["left", "outer", "join"]) {
                JoinKind::Left
            } else if self.eat_kws(&["right", "join"]) || self.eat_kws(&["right", "outer", "join"]) {
                JoinKind::Right
            } else if self.eat_kws(&["cross", "join"]) {
                JoinKind::Cross
            } else if self.is_kw("full") || self.is_kw("natural") {
                return Err(self.error("FULL and NATURAL joins are not supported yet"));
            } else {
                return Ok(left);
            };
            let right = self.table_ref()?;
            let on = if kind == JoinKind::Cross {
                None
            } else if self.eat_kw("on") {
                Some(self.expr()?)
            } else if self.eat_kw("using") {
                let cols = self.paren_ident_list()?;
                let (lname, rname) = (from_name(&left), from_name(&right));
                let mut cond: Option<Expr> = None;
                for c in cols {
                    let eq = Expr::binary(
                        BinaryOp::Eq,
                        Expr::Column { table: lname.clone(), name: c.clone() },
                        Expr::Column { table: rname.clone(), name: c },
                    );
                    cond = Some(match cond {
                        None => eq,
                        Some(prev) => Expr::binary(BinaryOp::And, prev, eq),
                    });
                }
                cond
            } else {
                return Err(self.error("expected ON or USING after JOIN"));
            };
            left = FromItem::Join { left: Box::new(left), right: Box::new(right), kind, on };
        }
    }

    // ---------- expressions ----------

    fn expr(&mut self) -> Result<Expr> {
        self.expr_bp(0)
    }

    fn expr_bp(&mut self, min_bp: u8) -> Result<Expr> {
        let mut lhs = self.prefix()?;
        loop {
            let tok = self.peek().clone();
            let (bp, op): (u8, Option<BinaryOp>) = match &tok {
                Tok::Word(w) => match w.as_str() {
                    "or" => (P_OR, Some(BinaryOp::Or)),
                    "and" => (P_AND, Some(BinaryOp::And)),
                    "is" | "in" | "like" | "ilike" | "between" => (P_CMP, None),
                    "not" if ["in", "like", "ilike", "between"].iter().any(|k| self.is_kw_at(1, k)) => (P_CMP, None),
                    _ => break,
                },
                Tok::Eq => (P_CMP, Some(BinaryOp::Eq)),
                Tok::NotEq => (P_CMP, Some(BinaryOp::NotEq)),
                Tok::Lt => (P_CMP, Some(BinaryOp::Lt)),
                Tok::LtEq => (P_CMP, Some(BinaryOp::LtEq)),
                Tok::Gt => (P_CMP, Some(BinaryOp::Gt)),
                Tok::GtEq => (P_CMP, Some(BinaryOp::GtEq)),
                Tok::Concat => (P_OTHER, Some(BinaryOp::Concat)),
                Tok::Arrow => (P_OTHER, Some(BinaryOp::JsonGet)),
                Tok::LongArrow => (P_OTHER, Some(BinaryOp::JsonGetText)),
                Tok::Plus => (P_ADD, Some(BinaryOp::Add)),
                Tok::Minus => (P_ADD, Some(BinaryOp::Sub)),
                Tok::Star => (P_MUL, Some(BinaryOp::Mul)),
                Tok::Slash => (P_MUL, Some(BinaryOp::Div)),
                Tok::Percent => (P_MUL, Some(BinaryOp::Mod)),
                Tok::DoubleColon => (P_CAST, None),
                _ => break,
            };
            if bp < min_bp || (bp == min_bp && bp == P_CMP) {
                break;
            }
            if let Some(op) = op {
                self.advance();
                let rhs = self.expr_bp(bp + 1)?;
                lhs = Expr::binary(op, lhs, rhs);
                continue;
            }
            // special infix forms
            if tok == Tok::DoubleColon {
                self.advance();
                let ty = self.type_name()?;
                lhs = Expr::Cast { expr: Box::new(lhs), ty };
                continue;
            }
            if self.eat_kw("is") {
                let negated = self.eat_kw("not");
                if self.eat_kw("null") {
                    lhs = Expr::IsNull { expr: Box::new(lhs), negated };
                } else if self.eat_kw("true") || self.eat_kw("false") {
                    let val = matches!(&self.toks[self.pos - 1].tok, Tok::Word(w) if w == "true");
                    let cmp = Expr::binary(BinaryOp::Eq, lhs, Expr::Literal(Literal::Bool(val)));
                    // IS TRUE never yields NULL
                    let e = Expr::Function { name: "coalesce".into(), args: vec![cmp, Expr::Literal(Literal::Bool(false))], distinct: false, star: false };
                    lhs = if negated { Expr::Unary { op: UnaryOp::Not, expr: Box::new(e) } } else { e };
                } else if self.eat_kws(&["distinct", "from"]) {
                    let rhs = self.expr_bp(P_CMP + 1)?;
                    let f = Expr::Function { name: "__is_distinct".into(), args: vec![lhs, rhs], distinct: false, star: false };
                    lhs = if negated { Expr::Unary { op: UnaryOp::Not, expr: Box::new(f) } } else { f };
                } else {
                    return Err(self.error("expected NULL, TRUE, FALSE or DISTINCT FROM after IS"));
                }
                continue;
            }
            let negated = self.eat_kw("not");
            if self.eat_kw("in") {
                self.expect(&Tok::LParen)?;
                if self.is_kw("select") {
                    let q = self.query()?;
                    self.expect(&Tok::RParen)?;
                    lhs = Expr::InSubquery { expr: Box::new(lhs), query: Box::new(q), negated };
                } else {
                    let mut list = Vec::new();
                    if !self.eat(&Tok::RParen) {
                        loop {
                            list.push(self.expr()?);
                            if !self.eat(&Tok::Comma) {
                                break;
                            }
                        }
                        self.expect(&Tok::RParen)?;
                    }
                    lhs = Expr::InList { expr: Box::new(lhs), list, negated };
                }
            } else if self.is_kw("like") || self.is_kw("ilike") {
                let ci = self.advance() == Tok::Word("ilike".into());
                let pattern = self.expr_bp(P_CMP + 1)?;
                lhs = Expr::Like { expr: Box::new(lhs), pattern: Box::new(pattern), negated, case_insensitive: ci };
            } else if self.eat_kw("between") {
                let low = self.expr_bp(P_CMP + 1)?;
                self.expect_kw("and")?;
                let high = self.expr_bp(P_CMP + 1)?;
                lhs = Expr::Between { expr: Box::new(lhs), low: Box::new(low), high: Box::new(high), negated };
            } else {
                return Err(self.error("expected IN, LIKE, ILIKE or BETWEEN after NOT"));
            }
        }
        Ok(lhs)
    }

    fn prefix(&mut self) -> Result<Expr> {
        let tok = self.advance();
        Ok(match tok {
            Tok::Number(n) => Expr::Literal(Literal::Number(n)),
            Tok::Str(s) => Expr::Literal(Literal::String(s)),
            Tok::Param(i) => Expr::Param(i),
            Tok::Minus => {
                let e = self.expr_bp(P_UNARY)?;
                match e {
                    Expr::Literal(Literal::Number(n)) => Expr::Literal(Literal::Number(match n.strip_prefix('-') {
                        Some(pos) => pos.to_string(),
                        None => format!("-{n}"),
                    })),
                    e => Expr::Unary { op: UnaryOp::Neg, expr: Box::new(e) },
                }
            }
            Tok::Plus => self.expr_bp(P_UNARY)?,
            Tok::LParen => {
                if self.is_kw("select") {
                    let q = self.query()?;
                    self.expect(&Tok::RParen)?;
                    Expr::Subquery(Box::new(q))
                } else {
                    let e = self.expr()?;
                    self.expect(&Tok::RParen)?;
                    e
                }
            }
            Tok::QuotedIdent(name) => self.column_or_call(name)?,
            Tok::Word(w) => match w.as_str() {
                "null" => Expr::Literal(Literal::Null),
                "default" => Expr::Function { name: "__default".into(), args: vec![], distinct: false, star: false },
                "true" => Expr::Literal(Literal::Bool(true)),
                "false" => Expr::Literal(Literal::Bool(false)),
                "not" => Expr::Unary { op: UnaryOp::Not, expr: Box::new(self.expr_bp(P_NOT)?) },
                "exists" => {
                    self.expect(&Tok::LParen)?;
                    let q = self.query()?;
                    self.expect(&Tok::RParen)?;
                    Expr::Exists { query: Box::new(q), negated: false }
                }
                "case" => self.case_expr()?,
                "cast" => {
                    self.expect(&Tok::LParen)?;
                    let e = self.expr()?;
                    self.expect_kw("as")?;
                    let ty = self.type_name()?;
                    self.expect(&Tok::RParen)?;
                    Expr::Cast { expr: Box::new(e), ty }
                }
                "extract" if self.peek() == &Tok::LParen => {
                    self.advance();
                    let field = self.any_ident()?;
                    self.expect_kw("from")?;
                    let e = self.expr()?;
                    self.expect(&Tok::RParen)?;
                    Expr::Function {
                        name: "date_part".into(),
                        args: vec![Expr::Literal(Literal::String(field)), e],
                        distinct: false,
                        star: false,
                    }
                }
                "current_timestamp" | "current_date" | "current_user" | "current_role" | "session_user" | "localtimestamp"
                    if self.peek() != &Tok::LParen =>
                {
                    Expr::Function { name: w, args: vec![], distinct: false, star: false }
                }
                "timestamp" | "date" | "uuid" | "json" | "jsonb" | "decimal" | "numeric"
                    if matches!(self.peek(), Tok::Str(_)) =>
                {
                    let s = self.string()?;
                    Expr::Cast { expr: Box::new(Expr::Literal(Literal::String(s))), ty: TypeName { name: w, modifiers: vec![] } }
                }
                "left" | "right" | "replace" if self.peek() == &Tok::LParen => self.column_or_call(w)?,
                _ if is_reserved(&w) => {
                    self.pos -= 1;
                    return Err(self.error(&format!("unexpected keyword {}", w.to_uppercase())));
                }
                _ => self.column_or_call(w)?,
            },
            other => {
                self.pos -= 1;
                return Err(self.error(&format!("expected an expression, found {}", other.describe())));
            }
        })
    }

    fn column_or_call(&mut self, first: String) -> Result<Expr> {
        if self.eat(&Tok::LParen) {
            let name = first;
            if self.eat(&Tok::Star) {
                self.expect(&Tok::RParen)?;
                return Ok(Expr::Function { name, args: vec![], distinct: false, star: true });
            }
            let distinct = self.eat_kw("distinct");
            let mut args = Vec::new();
            if !self.eat(&Tok::RParen) {
                loop {
                    args.push(self.expr()?);
                    if !self.eat(&Tok::Comma) {
                        break;
                    }
                }
                self.expect(&Tok::RParen)?;
            }
            return Ok(Expr::Function { name, args, distinct, star: false });
        }
        if self.eat(&Tok::Dot) {
            let second = self.any_ident()?;
            if self.eat(&Tok::Dot) {
                // schema.table.column
                let third = self.any_ident()?;
                return Ok(Expr::Column { table: Some(second), name: third });
            }
            if self.peek() == &Tok::LParen {
                // schema-qualified function call, e.g. auth.uid()
                return self.column_or_call(format!("{first}.{second}"));
            }
            return Ok(Expr::Column { table: Some(first), name: second });
        }
        Ok(Expr::Column { table: None, name: first })
    }

    fn case_expr(&mut self) -> Result<Expr> {
        let operand = if self.is_kw("when") { None } else { Some(Box::new(self.expr()?)) };
        let mut whens = Vec::new();
        while self.eat_kw("when") {
            let w = self.expr()?;
            self.expect_kw("then")?;
            let t = self.expr()?;
            whens.push((w, t));
        }
        if whens.is_empty() {
            return Err(self.error("CASE needs at least one WHEN"));
        }
        let else_ = if self.eat_kw("else") { Some(Box::new(self.expr()?)) } else { None };
        self.expect_kw("end")?;
        Ok(Expr::Case { operand, whens, else_ })
    }
}

fn from_name(f: &FromItem) -> Option<String> {
    match f {
        FromItem::Table { name, alias } => Some(alias.clone().unwrap_or_else(|| name.clone())),
        FromItem::Subquery { alias, .. } => Some(alias.clone()),
        FromItem::Join { right, .. } => from_name(right),
    }
}
