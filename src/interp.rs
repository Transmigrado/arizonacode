//! Tree-walking interpreter.

use crate::parser::{parse, BinOp, Expr, FnDef, Stmt, StmtKind, StrSeg, Target, UnOp};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::rc::Rc;

const MAX_DEPTH: usize = 5000;

const BUILTINS: &[&str] = &[
    "print", "len", "str", "num", "type", "push", "pop", "keys", "vals", "has", "map", "filter",
    "reduce", "sum", "join", "split", "sort", "rev", "range", "slice", "abs", "floor", "sqrt",
    "min", "max", "upper", "lower", "trim", "assert",
];

#[derive(Clone)]
pub enum Value {
    Nil,
    Bool(bool),
    Num(f64),
    Str(Rc<str>),
    List(Rc<RefCell<Vec<Value>>>),
    Map(Rc<RefCell<BTreeMap<String, Value>>>),
    Fn(Rc<Closure>),
    Builtin(&'static str),
}

pub struct Closure {
    def: Rc<FnDef>,
    env: EnvRef,
}

pub struct Env {
    vars: HashMap<String, Value>,
    parent: Option<EnvRef>,
}

pub type EnvRef = Rc<RefCell<Env>>;

/// Non-local exits: errors, `ret`, `break`, `next`.
pub enum Ctl {
    Err(String),
    Ret(Value),
    Break,
    Next,
}

type R = Result<Value, Ctl>;

fn err<T>(msg: impl Into<String>) -> Result<T, Ctl> {
    Err(Ctl::Err(msg.into()))
}

fn text(t: impl AsRef<str>) -> Value {
    Value::Str(Rc::from(t.as_ref()))
}

fn list(items: Vec<Value>) -> Value {
    Value::List(Rc::new(RefCell::new(items)))
}

impl Value {
    pub fn is_nil(&self) -> bool {
        matches!(self, Value::Nil)
    }

    fn truthy(&self) -> bool {
        !matches!(self, Value::Nil | Value::Bool(false))
    }

    fn type_name(&self) -> &'static str {
        match self {
            Value::Nil => "nil",
            Value::Bool(_) => "bool",
            Value::Num(_) => "num",
            Value::Str(_) => "str",
            Value::List(_) => "list",
            Value::Map(_) => "map",
            Value::Fn(_) | Value::Builtin(_) => "fn",
        }
    }

    /// Like Display, but strings are quoted (used inside lists/maps and the REPL).
    pub fn repr(&self) -> String {
        match self {
            Value::Str(t) => format!("{:?}", &**t),
            v => v.to_string(),
        }
    }
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Value::Nil => write!(f, "nil"),
            Value::Bool(b) => write!(f, "{b}"),
            Value::Num(n) => {
                if n.fract() == 0.0 && n.abs() < 1e15 {
                    write!(f, "{}", *n as i64)
                } else {
                    write!(f, "{n}")
                }
            }
            Value::Str(t) => write!(f, "{t}"),
            Value::List(l) => {
                let items: Vec<String> = l.borrow().iter().map(|v| v.repr()).collect();
                write!(f, "[{}]", items.join(", "))
            }
            Value::Map(m) => {
                let items: Vec<String> = m
                    .borrow()
                    .iter()
                    .map(|(k, v)| format!("{k}: {}", v.repr()))
                    .collect();
                write!(f, "{{{}}}", items.join(", "))
            }
            Value::Fn(c) => write!(f, "<fn {}>", c.def.name.as_deref().unwrap_or("_")),
            Value::Builtin(name) => write!(f, "<fn {name}>"),
        }
    }
}

fn equal(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Nil, Value::Nil) => true,
        (Value::Bool(x), Value::Bool(y)) => x == y,
        (Value::Num(x), Value::Num(y)) => x == y,
        (Value::Str(x), Value::Str(y)) => x == y,
        (Value::List(x), Value::List(y)) => {
            let (x, y) = (x.borrow(), y.borrow());
            x.len() == y.len() && x.iter().zip(y.iter()).all(|(p, q)| equal(p, q))
        }
        (Value::Map(x), Value::Map(y)) => {
            let (x, y) = (x.borrow(), y.borrow());
            x.len() == y.len()
                && x.iter()
                    .zip(y.iter())
                    .all(|((k1, v1), (k2, v2))| k1 == k2 && equal(v1, v2))
        }
        (Value::Fn(x), Value::Fn(y)) => Rc::ptr_eq(x, y),
        (Value::Builtin(x), Value::Builtin(y)) => x == y,
        _ => false,
    }
}

fn get(env: &EnvRef, name: &str) -> Option<Value> {
    let e = env.borrow();
    if let Some(v) = e.vars.get(name) {
        return Some(v.clone());
    }
    match &e.parent {
        Some(p) => get(p, name),
        None => None,
    }
}

/// Updates the nearest existing binding; otherwise defines it in `env`.
fn set(env: &EnvRef, name: &str, v: Value) {
    let mut cur = env.clone();
    loop {
        let found = cur.borrow().vars.contains_key(name);
        if found {
            cur.borrow_mut().vars.insert(name.to_string(), v);
            return;
        }
        let parent = cur.borrow().parent.clone();
        match parent {
            Some(p) => cur = p,
            None => break,
        }
    }
    env.borrow_mut().vars.insert(name.to_string(), v);
}

/// Resolves a (possibly negative) index against a length.
fn norm(n: f64, len: usize) -> Option<usize> {
    let k = if n < 0.0 { n + len as f64 } else { n };
    if k.fract() == 0.0 && k >= 0.0 && (k as usize) < len {
        Some(k as usize)
    } else {
        None
    }
}

fn index(o: &Value, i: &Value) -> R {
    match (o, i) {
        (Value::List(l), Value::Num(n)) => {
            let items = l.borrow();
            let found = norm(*n, items.len()).map(|k| items[k].clone());
            let len = items.len();
            drop(items);
            match found {
                Some(v) => Ok(v),
                None => err(format!("index {n} out of range (len {len})")),
            }
        }
        (Value::Str(t), Value::Num(n)) => {
            let chars: Vec<char> = t.chars().collect();
            match norm(*n, chars.len()) {
                Some(k) => Ok(text(chars[k].to_string())),
                None => err(format!("index {n} out of range (len {})", chars.len())),
            }
        }
        (Value::Map(m), Value::Str(k)) => {
            let found = m.borrow().get(&**k).cloned();
            Ok(found.unwrap_or(Value::Nil))
        }
        _ => err(format!("cannot index {} with {}", o.type_name(), i.type_name())),
    }
}

fn set_index(o: &Value, i: &Value, v: Value) -> Result<(), Ctl> {
    match (o, i) {
        (Value::List(l), Value::Num(n)) => {
            let mut items = l.borrow_mut();
            let len = items.len();
            match norm(*n, len) {
                Some(k) => {
                    items[k] = v;
                    Ok(())
                }
                None => err(format!("index {n} out of range (len {len})")),
            }
        }
        (Value::Map(m), Value::Str(k)) => {
            m.borrow_mut().insert(k.to_string(), v);
            Ok(())
        }
        _ => err(format!("cannot index {} with {}", o.type_name(), i.type_name())),
    }
}

fn range(a: f64, b: f64) -> Value {
    let mut items = Vec::new();
    let mut x = a;
    while x < b {
        items.push(Value::Num(x));
        x += 1.0;
    }
    list(items)
}

fn binop(op: BinOp, a: Value, b: Value) -> R {
    let v = match (op, &a, &b) {
        (BinOp::Eq, _, _) => Value::Bool(equal(&a, &b)),
        (BinOp::Ne, _, _) => Value::Bool(!equal(&a, &b)),
        (BinOp::Add, Value::Num(x), Value::Num(y)) => Value::Num(x + y),
        (BinOp::Sub, Value::Num(x), Value::Num(y)) => Value::Num(x - y),
        (BinOp::Mul, Value::Num(x), Value::Num(y)) => Value::Num(x * y),
        (BinOp::Div, Value::Num(x), Value::Num(y)) => {
            if *y == 0.0 {
                return err("division by zero");
            }
            Value::Num(x / y)
        }
        (BinOp::Mod, Value::Num(x), Value::Num(y)) => {
            if *y == 0.0 {
                return err("division by zero");
            }
            Value::Num(x.rem_euclid(*y))
        }
        (BinOp::Add, Value::Str(x), _) => text(format!("{x}{b}")),
        (BinOp::Add, _, Value::Str(y)) => text(format!("{a}{y}")),
        (BinOp::Add, Value::List(x), Value::List(y)) => {
            let mut items = x.borrow().clone();
            items.extend(y.borrow().iter().cloned());
            list(items)
        }
        (BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge, _, _) => {
            let ord = match (&a, &b) {
                (Value::Num(x), Value::Num(y)) => x.partial_cmp(y),
                (Value::Str(x), Value::Str(y)) => Some(x.cmp(y)),
                _ => None,
            };
            let Some(ord) = ord else {
                return err(format!(
                    "cannot compare {} with {}",
                    a.type_name(),
                    b.type_name()
                ));
            };
            Value::Bool(match op {
                BinOp::Lt => ord.is_lt(),
                BinOp::Le => ord.is_le(),
                BinOp::Gt => ord.is_gt(),
                _ => ord.is_ge(),
            })
        }
        _ => {
            return err(format!(
                "cannot apply {op:?} to {} and {}",
                a.type_name(),
                b.type_name()
            ))
        }
    };
    Ok(v)
}

pub struct Interp {
    globals: EnvRef,
    line: usize,
    depth: usize,
    /// When set, `print` appends here instead of writing to stdout.
    pub capture: Option<String>,
}

impl Interp {
    pub fn new() -> Self {
        let mut vars = HashMap::new();
        for &name in BUILTINS {
            vars.insert(name.to_string(), Value::Builtin(name));
        }
        Interp {
            globals: Rc::new(RefCell::new(Env { vars, parent: None })),
            line: 0,
            depth: 0,
            capture: None,
        }
    }

    /// Runs source in the global scope; returns the value of the last statement.
    pub fn run(&mut self, src: &str) -> Result<Value, String> {
        let prog = parse(src)?;
        let env = self.globals.clone();
        self.depth = 0;
        match self.block(&prog, &env) {
            Ok(v) | Err(Ctl::Ret(v)) => Ok(v),
            Err(Ctl::Err(m)) => Err(format!("line {}: {m}", self.line)),
            Err(Ctl::Break) | Err(Ctl::Next) => {
                Err(format!("line {}: break/next outside a loop", self.line))
            }
        }
    }

    fn block(&mut self, stmts: &[Stmt], env: &EnvRef) -> R {
        let mut last = Value::Nil;
        for st in stmts {
            last = self.stmt(st, env)?;
        }
        Ok(last)
    }

    fn stmt(&mut self, st: &Stmt, env: &EnvRef) -> R {
        self.line = st.line;
        match &st.kind {
            StmtKind::Expr(e) => self.eval(e, env),
            StmtKind::Assign(target, op, rhs) => {
                let mut v = self.eval(rhs, env)?;
                match target {
                    Target::Var(name) => {
                        if let Some(op) = op {
                            let Some(old) = get(env, name) else {
                                return err(format!("undefined: {name}"));
                            };
                            v = binop(*op, old, v)?;
                        }
                        set(env, name, v);
                    }
                    Target::Index(obj, idx) => {
                        let o = self.eval(obj, env)?;
                        let i = self.eval(idx, env)?;
                        if let Some(op) = op {
                            v = binop(*op, index(&o, &i)?, v)?;
                        }
                        set_index(&o, &i, v)?;
                    }
                    Target::Field(obj, key) => {
                        let o = self.eval(obj, env)?;
                        let i = text(key);
                        if let Some(op) = op {
                            v = binop(*op, index(&o, &i)?, v)?;
                        }
                        set_index(&o, &i, v)?;
                    }
                }
                Ok(Value::Nil)
            }
            StmtKind::Fn(def) => {
                let f = Value::Fn(Rc::new(Closure { def: def.clone(), env: env.clone() }));
                let name = def.name.clone().unwrap_or_default();
                env.borrow_mut().vars.insert(name, f);
                Ok(Value::Nil)
            }
            StmtKind::For(var, iter, body) => {
                let it = self.eval(iter, env)?;
                let items: Vec<Value> = match &it {
                    Value::List(l) => l.borrow().clone(),
                    Value::Str(t) => t.chars().map(|ch| text(ch.to_string())).collect(),
                    Value::Map(m) => m.borrow().keys().map(|k| text(k)).collect(),
                    v => return err(format!("cannot iterate over {}", v.type_name())),
                };
                for item in items {
                    env.borrow_mut().vars.insert(var.clone(), item);
                    match self.block(body, env) {
                        Ok(_) | Err(Ctl::Next) => {}
                        Err(Ctl::Break) => break,
                        Err(e) => return Err(e),
                    }
                }
                Ok(Value::Nil)
            }
            StmtKind::While(cond, body) => {
                while self.eval(cond, env)?.truthy() {
                    match self.block(body, env) {
                        Ok(_) | Err(Ctl::Next) => {}
                        Err(Ctl::Break) => break,
                        Err(e) => return Err(e),
                    }
                }
                Ok(Value::Nil)
            }
            StmtKind::Ret(value) => {
                let v = match value {
                    Some(e) => self.eval(e, env)?,
                    None => Value::Nil,
                };
                Err(Ctl::Ret(v))
            }
            StmtKind::Break => Err(Ctl::Break),
            StmtKind::Next => Err(Ctl::Next),
        }
    }

    fn eval(&mut self, e: &Expr, env: &EnvRef) -> R {
        let v = match e {
            Expr::Nil => Value::Nil,
            Expr::Bool(b) => Value::Bool(*b),
            Expr::Num(n) => Value::Num(*n),
            Expr::Str(segs) => {
                let mut out = String::new();
                for seg in segs {
                    match seg {
                        StrSeg::Lit(t) => out.push_str(t),
                        StrSeg::Expr(x) => {
                            let v = self.eval(x, env)?;
                            out.push_str(&v.to_string());
                        }
                    }
                }
                text(out)
            }
            Expr::Var(name) => match get(env, name) {
                Some(v) => v,
                None => return err(format!("undefined: {name}")),
            },
            Expr::List(items) => {
                let mut out = Vec::with_capacity(items.len());
                for item in items {
                    out.push(self.eval(item, env)?);
                }
                list(out)
            }
            Expr::Map(items) => {
                let mut out = BTreeMap::new();
                for (k, item) in items {
                    let v = self.eval(item, env)?;
                    out.insert(k.clone(), v);
                }
                Value::Map(Rc::new(RefCell::new(out)))
            }
            Expr::Unary(op, x) => {
                let v = self.eval(x, env)?;
                match (op, v) {
                    (UnOp::Not, v) => Value::Bool(!v.truthy()),
                    (UnOp::Neg, Value::Num(n)) => Value::Num(-n),
                    (UnOp::Neg, v) => return err(format!("cannot negate {}", v.type_name())),
                }
            }
            Expr::Binary(op, a, b) => {
                let x = self.eval(a, env)?;
                let y = self.eval(b, env)?;
                binop(*op, x, y)?
            }
            Expr::And(a, b) => {
                let x = self.eval(a, env)?;
                if x.truthy() {
                    self.eval(b, env)?
                } else {
                    x
                }
            }
            Expr::Or(a, b) => {
                let x = self.eval(a, env)?;
                if x.truthy() {
                    x
                } else {
                    self.eval(b, env)?
                }
            }
            Expr::Range(a, b) => {
                let x = self.eval(a, env)?;
                let y = self.eval(b, env)?;
                match (&x, &y) {
                    (Value::Num(p), Value::Num(q)) => range(*p, *q),
                    _ => return err("range bounds must be numbers"),
                }
            }
            Expr::Call(callee, args, line) => {
                let f = self.eval(callee, env)?;
                let mut argv = Vec::with_capacity(args.len());
                for a in args {
                    argv.push(self.eval(a, env)?);
                }
                self.line = *line;
                let out = self.call(&f, argv)?;
                self.line = *line;
                out
            }
            Expr::Index(obj, idx) => {
                let o = self.eval(obj, env)?;
                let i = self.eval(idx, env)?;
                index(&o, &i)?
            }
            Expr::Field(obj, key) => {
                let o = self.eval(obj, env)?;
                index(&o, &text(key))?
            }
            Expr::Lambda(def) => {
                Value::Fn(Rc::new(Closure { def: def.clone(), env: env.clone() }))
            }
            Expr::If(cond, then, els) => {
                if self.eval(cond, env)?.truthy() {
                    self.block(then, env)?
                } else if let Some(els) = els {
                    self.block(els, env)?
                } else {
                    Value::Nil
                }
            }
        };
        Ok(v)
    }

    fn call(&mut self, f: &Value, args: Vec<Value>) -> R {
        match f {
            Value::Fn(c) => {
                let def = &c.def;
                if args.len() != def.params.len() {
                    return err(format!(
                        "{} expects {} args, got {}",
                        def.name.as_deref().unwrap_or("fn"),
                        def.params.len(),
                        args.len()
                    ));
                }
                if self.depth >= MAX_DEPTH {
                    return err("recursion too deep");
                }
                let vars: HashMap<String, Value> =
                    def.params.iter().cloned().zip(args).collect();
                let env = Rc::new(RefCell::new(Env { vars, parent: Some(c.env.clone()) }));
                self.depth += 1;
                let out = self.block(&def.body, &env);
                self.depth -= 1;
                match out {
                    Err(Ctl::Ret(v)) => Ok(v),
                    Err(Ctl::Break) | Err(Ctl::Next) => err("break/next outside a loop"),
                    other => other,
                }
            }
            Value::Builtin(name) => self.builtin(name, args),
            v => err(format!("{} is not callable", v.type_name())),
        }
    }

    fn builtin(&mut self, name: &str, args: Vec<Value>) -> R {
        use Value::{Bool, List, Map, Nil, Num, Str};
        let v = match (name, args.as_slice()) {
            ("print", _) => {
                let parts: Vec<String> = args.iter().map(|v| v.to_string()).collect();
                let line = parts.join(" ");
                match &mut self.capture {
                    Some(buf) => {
                        buf.push_str(&line);
                        buf.push('\n');
                    }
                    None => println!("{line}"),
                }
                Nil
            }
            ("len", [List(l)]) => Num(l.borrow().len() as f64),
            ("len", [Str(t)]) => Num(t.chars().count() as f64),
            ("len", [Map(m)]) => Num(m.borrow().len() as f64),
            ("str", [v]) => text(v.to_string()),
            ("num", [Num(n)]) => Num(*n),
            ("num", [Str(t)]) => match t.trim().parse::<f64>() {
                Ok(n) => Num(n),
                Err(_) => Nil,
            },
            ("type", [v]) => text(v.type_name()),
            ("push", [List(l), v]) => {
                l.borrow_mut().push(v.clone());
                args[0].clone()
            }
            ("pop", [List(l)]) => {
                let last = l.borrow_mut().pop();
                last.unwrap_or(Nil)
            }
            ("keys", [Map(m)]) => list(m.borrow().keys().map(|k| text(k)).collect()),
            ("vals", [Map(m)]) => list(m.borrow().values().cloned().collect()),
            ("has", [Map(m), Str(k)]) => Bool(m.borrow().contains_key(&**k)),
            ("has", [List(l), v]) => Bool(l.borrow().iter().any(|x| equal(x, v))),
            ("has", [Str(t), Str(sub)]) => Bool(t.contains(&**sub)),
            ("map", [List(l), f]) => {
                let items = l.borrow().clone();
                let mut out = Vec::with_capacity(items.len());
                for x in items {
                    out.push(self.call(f, vec![x])?);
                }
                list(out)
            }
            ("filter", [List(l), f]) => {
                let items = l.borrow().clone();
                let mut out = Vec::new();
                for x in items {
                    if self.call(f, vec![x.clone()])?.truthy() {
                        out.push(x);
                    }
                }
                list(out)
            }
            ("reduce", [List(l), f, init]) => {
                let items = l.borrow().clone();
                let mut acc = init.clone();
                for x in items {
                    acc = self.call(f, vec![acc, x])?;
                }
                acc
            }
            ("sum", [List(l)]) => {
                let mut total = 0.0;
                for x in l.borrow().iter() {
                    match x {
                        Num(n) => total += n,
                        v => return err(format!("sum: expected num, got {}", v.type_name())),
                    }
                }
                Num(total)
            }
            ("join", [List(l), Str(sep)]) => {
                let parts: Vec<String> = l.borrow().iter().map(|v| v.to_string()).collect();
                text(parts.join(&**sep))
            }
            ("split", [Str(t), Str(sep)]) => {
                let parts: Vec<Value> = if sep.is_empty() {
                    t.chars().map(|ch| text(ch.to_string())).collect()
                } else {
                    t.split(&**sep).map(|p| text(p)).collect()
                };
                list(parts)
            }
            ("sort", [List(l)]) => {
                let mut items = l.borrow().clone();
                items.sort_by(|a, b| match (a, b) {
                    (Num(x), Num(y)) => x.partial_cmp(y).unwrap_or(std::cmp::Ordering::Equal),
                    (Str(x), Str(y)) => x.cmp(y),
                    _ => std::cmp::Ordering::Equal,
                });
                list(items)
            }
            ("rev", [List(l)]) => {
                let mut items = l.borrow().clone();
                items.reverse();
                list(items)
            }
            ("range", [Num(a), Num(b)]) => range(*a, *b),
            ("slice", [List(l), Num(a), Num(b)]) => {
                let items = l.borrow();
                let (lo, hi) = bounds(*a, *b, items.len());
                list(items[lo..hi].to_vec())
            }
            ("slice", [Str(t), Num(a), Num(b)]) => {
                let chars: Vec<char> = t.chars().collect();
                let (lo, hi) = bounds(*a, *b, chars.len());
                text(chars[lo..hi].iter().collect::<String>())
            }
            ("abs", [Num(n)]) => Num(n.abs()),
            ("floor", [Num(n)]) => Num(n.floor()),
            ("sqrt", [Num(n)]) => Num(n.sqrt()),
            ("min", [Num(a), Num(b)]) => Num(a.min(*b)),
            ("max", [Num(a), Num(b)]) => Num(a.max(*b)),
            ("upper", [Str(t)]) => text(t.to_uppercase()),
            ("lower", [Str(t)]) => text(t.to_lowercase()),
            ("trim", [Str(t)]) => text(t.trim()),
            ("assert", [v]) => {
                if !v.truthy() {
                    return err("assertion failed");
                }
                Nil
            }
            ("assert", [v, msg]) => {
                if !v.truthy() {
                    return err(format!("assertion failed: {msg}"));
                }
                Nil
            }
            _ => {
                let types: Vec<&str> = args.iter().map(|v| v.type_name()).collect();
                return err(format!("bad arguments: {name}({})", types.join(", ")));
            }
        };
        Ok(v)
    }
}

/// Clamps a `[a, b)` slice request to a valid range for `len` items.
fn bounds(a: f64, b: f64, len: usize) -> (usize, usize) {
    let fix = |n: f64| -> usize {
        let k = if n < 0.0 { n + len as f64 } else { n };
        k.max(0.0).min(len as f64) as usize
    };
    let lo = fix(a);
    let hi = fix(b).max(lo);
    (lo, hi)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn out(src: &str) -> String {
        let mut it = Interp::new();
        it.capture = Some(String::new());
        if let Err(e) = it.run(src) {
            panic!("{e}");
        }
        it.capture.unwrap()
    }

    fn fails(src: &str) -> String {
        let mut it = Interp::new();
        it.capture = Some(String::new());
        match it.run(src) {
            Ok(_) => panic!("expected an error"),
            Err(e) => e,
        }
    }

    #[test]
    fn arithmetic_and_precedence() {
        assert_eq!(out("print(1 + 2 * 3, (1 + 2) * 3, 7 % 3, -2 + 5, 1 / 4)"), "7 9 1 3 0.25\n");
    }

    #[test]
    fn strings_and_interpolation() {
        assert_eq!(out("n = 3\nprint(\"n={n} sq={n * n} \\{x}\")"), "n=3 sq=9 {x}\n");
    }

    #[test]
    fn functions_and_recursion() {
        let src = "fn fib(n) = if n < 2 { n } else { fib(n - 1) + fib(n - 2) }\nprint(fib(15))";
        assert_eq!(out(src), "610\n");
    }

    #[test]
    fn block_fn_and_ret() {
        let src = "fn sign(n) {\n  if n < 0 { ret -1 }\n  if n == 0 { ret 0 }\n  1\n}\nprint(sign(-5), sign(0), sign(9))";
        assert_eq!(out(src), "-1 0 1\n");
    }

    #[test]
    fn pipes_and_lambdas() {
        let src = "1..6\n  |> filter(x -> x % 2 == 1)\n  |> map(x -> x * x)\n  |> sum\n  |> print";
        assert_eq!(out(src), "35\n");
        assert_eq!(out("print(reduce([1, 2, 3], (a, b) -> a + b, 10))"), "16\n");
    }

    #[test]
    fn lists_and_maps() {
        let src = "u = {name: \"Ana\", tags: [1, 2]}\nu.age = 30\nu.tags[0] += 9\nprint(u)\nprint(u.tags[-1], u.missing, len(u))";
        assert_eq!(out(src), "{age: 30, name: \"Ana\", tags: [10, 2]}\n2 nil 3\n");
    }

    #[test]
    fn loops() {
        let src = "t = 0\nfor i in 0..10 {\n  if i == 3 { next }\n  if i == 6 { break }\n  t += i\n}\nw = 0\nwhile w < 3 { w += 1 }\nprint(t, w)";
        assert_eq!(out(src), "12 3\n");
    }

    #[test]
    fn closures() {
        let src = "fn counter() {\n  n = 0\n  fn() {\n    n += 1\n    n\n  }\n}\nc = counter()\nc()\nprint(c(), c())";
        assert_eq!(out(src), "2 3\n");
    }

    #[test]
    fn else_if_chain() {
        let src = "fn f(n) = if n % 15 == 0 { \"FizzBuzz\" } else if n % 3 == 0 { \"Fizz\" } else if n % 5 == 0 { \"Buzz\" } else { n }\nprint(1..16 |> map(f) |> join(\" \"))";
        assert_eq!(
            out(src),
            "1 2 Fizz 4 Buzz Fizz 7 8 Fizz Buzz 11 Fizz 13 14 FizzBuzz\n"
        );
    }

    #[test]
    fn errors_carry_line_numbers() {
        assert_eq!(fails("x = 1\nprint(y)"), "line 2: undefined: y");
        assert_eq!(fails("x = 1 / 0"), "line 1: division by zero");
        assert!(fails("fn f(a) = a\nf(1, 2)").contains("f expects 1 args, got 2"));
        assert!(fails("x = (1 + ").starts_with("line 1:"));
    }
}
