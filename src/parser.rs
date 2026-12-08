//! Tokens -> AST (recursive descent).

use crate::lexer::{lex, StrPart, Tok, Token};
use std::rc::Rc;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum UnOp {
    Neg,
    Not,
}

pub enum StrSeg {
    Lit(String),
    Expr(Expr),
}

pub struct FnDef {
    pub name: Option<String>,
    pub params: Vec<String>,
    pub body: Vec<Stmt>,
}

pub enum Expr {
    Nil,
    Bool(bool),
    Num(f64),
    Str(Vec<StrSeg>),
    Var(String),
    List(Vec<Expr>),
    Map(Vec<(String, Expr)>),
    Unary(UnOp, Box<Expr>),
    Binary(BinOp, Box<Expr>, Box<Expr>),
    And(Box<Expr>, Box<Expr>),
    Or(Box<Expr>, Box<Expr>),
    Range(Box<Expr>, Box<Expr>),
    /// callee, args, source line
    Call(Box<Expr>, Vec<Expr>, usize),
    Index(Box<Expr>, Box<Expr>),
    Field(Box<Expr>, String),
    Lambda(Rc<FnDef>),
    If(Box<Expr>, Vec<Stmt>, Option<Vec<Stmt>>),
    /// body, optional `catch name { ... }`; without a handler an error yields nil
    Try(Vec<Stmt>, Option<(String, Vec<Stmt>)>),
}

pub enum Target {
    Var(String),
    Index(Expr, Expr),
    Field(Expr, String),
}

pub enum StmtKind {
    Expr(Expr),
    /// target, compound operator (`+=` etc.), value
    Assign(Target, Option<BinOp>, Expr),
    Fn(Rc<FnDef>),
    For(String, Expr, Vec<Stmt>),
    While(Expr, Vec<Stmt>),
    Ret(Option<Expr>),
    Break,
    Next,
    /// module path (relative to the current file), name it is bound to
    Use(String, String),
}

pub struct Stmt {
    pub kind: StmtKind,
    pub line: usize,
}

type PResult<T> = Result<T, String>;

pub fn parse(src: &str) -> PResult<Vec<Stmt>> {
    let mut p = Parser { toks: lex(src)?, pos: 0 };
    let mut out = Vec::new();
    loop {
        p.skip_nl();
        if *p.peek() == Tok::Eof {
            break;
        }
        out.push(p.stmt()?);
        p.end_stmt()?;
    }
    Ok(out)
}

struct Parser {
    toks: Vec<Token>,
    pos: usize,
}

impl Parser {
    fn peek(&self) -> &Tok {
        self.peek_at(0)
    }

    fn peek_at(&self, k: usize) -> &Tok {
        let i = (self.pos + k).min(self.toks.len() - 1);
        &self.toks[i].tok
    }

    fn line(&self) -> usize {
        let i = self.pos.min(self.toks.len() - 1);
        self.toks[i].line
    }

    fn advance(&mut self) -> Tok {
        let t = self.peek().clone();
        if self.pos < self.toks.len() - 1 {
            self.pos += 1;
        }
        t
    }

    fn eat(&mut self, t: &Tok) -> bool {
        if self.peek() == t {
            self.advance();
            true
        } else {
            false
        }
    }

    fn err(&self, msg: &str) -> String {
        format!("line {}: {msg}", self.line())
    }

    fn expect(&mut self, t: &Tok, what: &str) -> PResult<()> {
        if self.eat(t) {
            Ok(())
        } else {
            let found = format!("{:?}", self.peek());
            Err(self.err(&format!("expected {what}, found {found}")))
        }
    }

    fn ident(&mut self) -> PResult<String> {
        match self.peek().clone() {
            Tok::Ident(n) => {
                self.advance();
                Ok(n)
            }
            t => Err(self.err(&format!("expected a name, found {t:?}"))),
        }
    }

    fn skip_nl(&mut self) {
        while *self.peek() == Tok::Newline {
            self.advance();
        }
    }

    /// Offset of the next token that is not a newline.
    fn past_nl(&self) -> usize {
        let mut k = 0;
        while *self.peek_at(k) == Tok::Newline {
            k += 1;
        }
        k
    }

    fn end_stmt(&mut self) -> PResult<()> {
        match self.peek() {
            Tok::Newline | Tok::Eof | Tok::RBrace => Ok(()),
            t => {
                let found = format!("{t:?}");
                Err(self.err(&format!("unexpected {found}")))
            }
        }
    }

    // ---- statements ----

    fn block(&mut self) -> PResult<Vec<Stmt>> {
        self.expect(&Tok::LBrace, "'{'")?;
        let mut out = Vec::new();
        loop {
            self.skip_nl();
            if self.eat(&Tok::RBrace) {
                break;
            }
            if *self.peek() == Tok::Eof {
                return Err(self.err("missing '}'"));
            }
            out.push(self.stmt()?);
            self.end_stmt()?;
        }
        Ok(out)
    }

    fn stmt(&mut self) -> PResult<Stmt> {
        let line = self.line();
        let first = self.peek().clone();
        let named_fn = first == Tok::Fn && matches!(self.peek_at(1), Tok::Ident(_));
        let kind = if named_fn {
            self.advance();
            let name = self.ident()?;
            StmtKind::Fn(self.fn_rest(Some(name))?)
        } else {
            match first {
                Tok::For => {
                    self.advance();
                    let var = self.ident()?;
                    self.expect(&Tok::In, "'in'")?;
                    let iter = self.expr()?;
                    let body = self.block()?;
                    StmtKind::For(var, iter, body)
                }
                Tok::While => {
                    self.advance();
                    let cond = self.expr()?;
                    let body = self.block()?;
                    StmtKind::While(cond, body)
                }
                Tok::Ret => {
                    self.advance();
                    let bare = matches!(self.peek(), Tok::Newline | Tok::Eof | Tok::RBrace);
                    let value = if bare { None } else { Some(self.expr()?) };
                    StmtKind::Ret(value)
                }
                Tok::Break => {
                    self.advance();
                    StmtKind::Break
                }
                Tok::Use => {
                    self.advance();
                    match self.advance() {
                        Tok::Ident(name) => StmtKind::Use(name.clone(), name),
                        Tok::Str(parts) => match parts.as_slice() {
                            [StrPart::Lit(path)] => {
                                let file = path.rsplit('/').next().unwrap_or("");
                                let name = file.strip_suffix(".az").unwrap_or(file);
                                let valid = !name.is_empty()
                                    && name.chars().all(|ch| ch.is_alphanumeric() || ch == '_')
                                    && !name.starts_with(|ch: char| ch.is_ascii_digit());
                                if !valid {
                                    return Err(self.err("module file name must be a valid name"));
                                }
                                StmtKind::Use(path.clone(), name.to_string())
                            }
                            _ => return Err(self.err("module path cannot use interpolation")),
                        },
                        t => return Err(self.err(&format!("expected a module, found {t:?}"))),
                    }
                }
                Tok::Next => {
                    self.advance();
                    StmtKind::Next
                }
                _ => self.simple_stmt()?,
            }
        };
        Ok(Stmt { kind, line })
    }

    /// An expression, or an assignment such as `x = e` or `x.k += e`.
    fn simple_stmt(&mut self) -> PResult<StmtKind> {
        let e = self.expr()?;
        let op = match self.peek() {
            Tok::Assign => None,
            Tok::PlusEq => Some(BinOp::Add),
            Tok::MinusEq => Some(BinOp::Sub),
            Tok::StarEq => Some(BinOp::Mul),
            Tok::SlashEq => Some(BinOp::Div),
            _ => return Ok(StmtKind::Expr(e)),
        };
        let target = match e {
            Expr::Var(n) => Target::Var(n),
            Expr::Index(a, b) => Target::Index(*a, *b),
            Expr::Field(a, k) => Target::Field(*a, k),
            _ => return Err(self.err("invalid assignment target")),
        };
        self.advance();
        self.skip_nl();
        let value = self.expr()?;
        Ok(StmtKind::Assign(target, op, value))
    }

    /// Parses `(params) = expr` or `(params) { block }` after `fn [name]`.
    fn fn_rest(&mut self, name: Option<String>) -> PResult<Rc<FnDef>> {
        self.expect(&Tok::LParen, "'('")?;
        let params = self.params()?;
        let body = if self.eat(&Tok::Assign) {
            self.skip_nl();
            let line = self.line();
            let e = self.expr()?;
            vec![Stmt { kind: StmtKind::Expr(e), line }]
        } else {
            self.block()?
        };
        Ok(Rc::new(FnDef { name, params, body }))
    }

    /// Parameter names up to and including the closing `)`.
    fn params(&mut self) -> PResult<Vec<String>> {
        let mut params = Vec::new();
        loop {
            self.skip_nl();
            if self.eat(&Tok::RParen) {
                break;
            }
            params.push(self.ident()?);
            self.skip_nl();
            if !self.eat(&Tok::Comma) {
                self.expect(&Tok::RParen, "')'")?;
                break;
            }
        }
        Ok(params)
    }

    // ---- expressions, lowest precedence first ----

    fn expr(&mut self) -> PResult<Expr> {
        self.pipe()
    }

    /// `a |> f(b)` is `f(a, b)`; `a |> f` is `f(a)`. A pipe may start a new line.
    fn pipe(&mut self) -> PResult<Expr> {
        let mut left = self.or()?;
        loop {
            let k = self.past_nl();
            if *self.peek_at(k) != Tok::Pipe {
                break;
            }
            self.pos += k + 1;
            self.skip_nl();
            let line = self.line();
            let rhs = self.or()?;
            left = match rhs {
                Expr::Call(f, mut args, l) => {
                    args.insert(0, left);
                    Expr::Call(f, args, l)
                }
                f => Expr::Call(Box::new(f), vec![left], line),
            };
        }
        Ok(left)
    }

    fn or(&mut self) -> PResult<Expr> {
        let mut left = self.and()?;
        while self.eat(&Tok::Or) {
            self.skip_nl();
            let right = self.and()?;
            left = Expr::Or(Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn and(&mut self) -> PResult<Expr> {
        let mut left = self.not()?;
        while self.eat(&Tok::And) {
            self.skip_nl();
            let right = self.not()?;
            left = Expr::And(Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn not(&mut self) -> PResult<Expr> {
        if self.eat(&Tok::Not) {
            let e = self.not()?;
            Ok(Expr::Unary(UnOp::Not, Box::new(e)))
        } else {
            self.cmp()
        }
    }

    fn binary(
        &mut self,
        next: fn(&mut Parser) -> PResult<Expr>,
        ops: &[(Tok, BinOp)],
    ) -> PResult<Expr> {
        let mut left = next(self)?;
        loop {
            let mut found = None;
            for (t, op) in ops {
                if self.peek() == t {
                    found = Some(*op);
                    break;
                }
            }
            let Some(op) = found else {
                return Ok(left);
            };
            self.advance();
            self.skip_nl();
            let right = next(self)?;
            left = Expr::Binary(op, Box::new(left), Box::new(right));
        }
    }

    fn cmp(&mut self) -> PResult<Expr> {
        self.binary(
            Parser::range,
            &[
                (Tok::Eq, BinOp::Eq),
                (Tok::Ne, BinOp::Ne),
                (Tok::Le, BinOp::Le),
                (Tok::Ge, BinOp::Ge),
                (Tok::Lt, BinOp::Lt),
                (Tok::Gt, BinOp::Gt),
            ],
        )
    }

    fn range(&mut self) -> PResult<Expr> {
        let left = self.add()?;
        if self.eat(&Tok::DotDot) {
            let right = self.add()?;
            return Ok(Expr::Range(Box::new(left), Box::new(right)));
        }
        Ok(left)
    }

    fn add(&mut self) -> PResult<Expr> {
        self.binary(Parser::mul, &[(Tok::Plus, BinOp::Add), (Tok::Minus, BinOp::Sub)])
    }

    fn mul(&mut self) -> PResult<Expr> {
        self.binary(
            Parser::unary,
            &[
                (Tok::Star, BinOp::Mul),
                (Tok::Slash, BinOp::Div),
                (Tok::Percent, BinOp::Mod),
            ],
        )
    }

    fn unary(&mut self) -> PResult<Expr> {
        if self.eat(&Tok::Minus) {
            let e = self.unary()?;
            Ok(Expr::Unary(UnOp::Neg, Box::new(e)))
        } else {
            self.postfix()
        }
    }

    fn postfix(&mut self) -> PResult<Expr> {
        let mut e = self.primary()?;
        loop {
            let line = self.line();
            if self.eat(&Tok::LParen) {
                let args = self.list_until(&Tok::RParen)?;
                e = Expr::Call(Box::new(e), args, line);
            } else if self.eat(&Tok::LBrack) {
                self.skip_nl();
                let i = self.expr()?;
                self.skip_nl();
                self.expect(&Tok::RBrack, "']'")?;
                e = Expr::Index(Box::new(e), Box::new(i));
            } else if self.eat(&Tok::Dot) {
                let k = self.ident()?;
                e = Expr::Field(Box::new(e), k);
            } else {
                return Ok(e);
            }
        }
    }

    /// Comma-separated expressions up to and including `close`.
    fn list_until(&mut self, close: &Tok) -> PResult<Vec<Expr>> {
        let mut out = Vec::new();
        loop {
            self.skip_nl();
            if self.eat(close) {
                break;
            }
            out.push(self.expr()?);
            self.skip_nl();
            if !self.eat(&Tok::Comma) {
                self.expect(close, "',' or a closing bracket")?;
                break;
            }
        }
        Ok(out)
    }

    /// After a consumed `(`: is this `(a, b) -> ...`?
    fn lambda_ahead(&self) -> bool {
        let mut k = 0;
        if *self.peek_at(0) == Tok::RParen {
            return *self.peek_at(1) == Tok::Arrow;
        }
        loop {
            if !matches!(self.peek_at(k), Tok::Ident(_)) {
                return false;
            }
            match self.peek_at(k + 1) {
                Tok::Comma => k += 2,
                Tok::RParen => return *self.peek_at(k + 2) == Tok::Arrow,
                _ => return false,
            }
        }
    }

    fn lambda(&mut self, params: Vec<String>) -> PResult<Expr> {
        self.skip_nl();
        let line = self.line();
        // The body may be an assignment, so callbacks can be `() -> n += 1`.
        let kind = self.simple_stmt()?;
        Ok(Expr::Lambda(Rc::new(FnDef {
            name: None,
            params,
            body: vec![Stmt { kind, line }],
        })))
    }

    fn primary(&mut self) -> PResult<Expr> {
        let line = self.line();
        match self.advance() {
            Tok::Num(n) => Ok(Expr::Num(n)),
            Tok::True => Ok(Expr::Bool(true)),
            Tok::False => Ok(Expr::Bool(false)),
            Tok::Nil => Ok(Expr::Nil),
            Tok::Str(parts) => {
                let mut segs = Vec::new();
                for part in parts {
                    match part {
                        StrPart::Lit(t) => segs.push(StrSeg::Lit(t)),
                        StrPart::Code(src) => {
                            let toks = lex(&src)
                                .map_err(|e| format!("line {line}: in string: {e}"))?;
                            let mut sub = Parser { toks, pos: 0 };
                            let e = sub
                                .expr()
                                .map_err(|e| format!("line {line}: in string: {e}"))?;
                            sub.skip_nl();
                            if *sub.peek() != Tok::Eof {
                                return Err(format!(
                                    "line {line}: bad expression in string: {{{src}}}"
                                ));
                            }
                            segs.push(StrSeg::Expr(e));
                        }
                    }
                }
                Ok(Expr::Str(segs))
            }
            Tok::Ident(name) => {
                if self.eat(&Tok::Arrow) {
                    self.lambda(vec![name])
                } else {
                    Ok(Expr::Var(name))
                }
            }
            Tok::LParen => {
                if self.lambda_ahead() {
                    let params = self.params()?;
                    self.expect(&Tok::Arrow, "'->'")?;
                    self.lambda(params)
                } else {
                    self.skip_nl();
                    let e = self.expr()?;
                    self.skip_nl();
                    self.expect(&Tok::RParen, "')'")?;
                    Ok(e)
                }
            }
            Tok::LBrack => Ok(Expr::List(self.list_until(&Tok::RBrack)?)),
            Tok::LBrace => self.map_rest(),
            Tok::Fn => Ok(Expr::Lambda(self.fn_rest(None)?)),
            Tok::If => self.if_rest(),
            Tok::Try => {
                let body = self.block()?;
                let k = self.past_nl();
                let handler = if *self.peek_at(k) == Tok::Catch {
                    self.pos += k + 1;
                    let name = self.ident()?;
                    Some((name, self.block()?))
                } else {
                    None
                };
                Ok(Expr::Try(body, handler))
            }
            t => Err(format!("line {line}: unexpected {t:?}")),
        }
    }

    /// Map literal after a consumed `{`.
    fn map_rest(&mut self) -> PResult<Expr> {
        let mut items = Vec::new();
        loop {
            self.skip_nl();
            if self.eat(&Tok::RBrace) {
                break;
            }
            let key = match self.advance() {
                Tok::Ident(k) => k,
                Tok::Str(parts) => match parts.as_slice() {
                    [StrPart::Lit(s)] => s.clone(),
                    _ => return Err(self.err("map keys cannot use interpolation")),
                },
                t => return Err(self.err(&format!("expected a map key, found {t:?}"))),
            };
            self.expect(&Tok::Colon, "':'")?;
            self.skip_nl();
            let value = self.expr()?;
            items.push((key, value));
            self.skip_nl();
            if !self.eat(&Tok::Comma) {
                self.expect(&Tok::RBrace, "',' or '}'")?;
                break;
            }
        }
        Ok(Expr::Map(items))
    }

    /// `cond { ... } [else if ... | else { ... }]` after a consumed `if`.
    fn if_rest(&mut self) -> PResult<Expr> {
        let cond = self.expr()?;
        let then = self.block()?;
        let k = self.past_nl();
        let els = if *self.peek_at(k) == Tok::Else {
            self.pos += k + 1;
            if *self.peek() == Tok::If {
                let line = self.line();
                self.advance();
                let nested = self.if_rest()?;
                Some(vec![Stmt { kind: StmtKind::Expr(nested), line }])
            } else {
                Some(self.block()?)
            }
        } else {
            None
        };
        Ok(Expr::If(Box::new(cond), then, els))
    }
}
