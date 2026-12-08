//! Tree-walking interpreter.

use crate::parser::{parse, BinOp, Expr, FnDef, Stmt, StmtKind, StrSeg, Target, UnOp};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const MAX_DEPTH: usize = 5000;

const BUILTINS: &[&str] = &[
    "print", "len", "str", "num", "type", "push", "pop", "keys", "vals", "has", "map", "filter",
    "reduce", "sum", "join", "split", "sort", "rev", "range", "slice", "abs", "floor", "sqrt",
    "min", "max", "upper", "lower", "trim", "assert", "input", "fail", "eprint", "exit", "args",
    "env", "read", "write", "append", "exists", "isdir", "ls", "rm", "mkdir", "sh", "to_json",
    "from_json", "now", "sleep", "rand", "replace", "find", "starts", "ends", "lines", "round",
    "ceil", "pow", "del", "window", "label", "heading", "button", "field", "check", "slider",
    "row", "col", "sep",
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
    /// Source file the function was defined in, for error messages.
    file: Rc<str>,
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

    pub fn truthy(&self) -> bool {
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
/// The root scope (builtins) is never written: `sum = 0` shadows `sum` locally.
fn set(env: &EnvRef, name: &str, v: Value) {
    let mut cur = env.clone();
    loop {
        let found = {
            let scope = cur.borrow();
            scope.parent.is_some() && scope.vars.contains_key(name)
        };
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
    /// Root scope holding the builtins; every module's scope is a child of it.
    builtins: EnvRef,
    globals: EnvRef,
    line: usize,
    depth: usize,
    /// File being executed ("" for snippets and the REPL).
    file: Rc<str>,
    /// Directory of each file being loaded; `use` resolves against the last one.
    dirs: Vec<PathBuf>,
    modules: HashMap<PathBuf, Value>,
    loading: Vec<PathBuf>,
    rng: u64,
    /// Source files of a standalone executable; when set, `use` reads from here.
    bundle: Option<HashMap<PathBuf, String>>,
    /// Command-line arguments after the script path, returned by `args()`.
    pub script_args: Vec<String>,
    /// When set, `print` appends here instead of writing to stdout.
    pub capture: Option<String>,
}

impl Interp {
    pub fn new() -> Self {
        let mut vars = HashMap::new();
        for &name in BUILTINS {
            vars.insert(name.to_string(), Value::Builtin(name));
        }
        let builtins = Rc::new(RefCell::new(Env { vars, parent: None }));
        let globals = Rc::new(RefCell::new(Env {
            vars: HashMap::new(),
            parent: Some(builtins.clone()),
        }));
        let seed = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0);
        Interp {
            builtins,
            globals,
            line: 0,
            depth: 0,
            file: Rc::from(""),
            dirs: Vec::new(),
            modules: HashMap::new(),
            loading: Vec::new(),
            rng: mix(seed) | 1,
            bundle: None,
            script_args: Vec::new(),
            capture: None,
        }
    }

    /// Runs a file; `use` inside it resolves relative to the file's directory.
    pub fn run_file(&mut self, path: &str) -> Result<Value, String> {
        let src = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
        let dir = Path::new(path).parent().map(Path::to_path_buf).unwrap_or_default();
        self.dirs.push(dir);
        self.file = Rc::from(path);
        let out = self.exec(&src);
        self.dirs.pop();
        out
    }

    /// Runs the files of a standalone executable; the first one is the main script.
    pub fn run_bundle(&mut self, files: Vec<(PathBuf, String)>) -> Result<Value, String> {
        let Some((main, src)) = files.first().cloned() else {
            return Err("empty program".to_string());
        };
        self.dirs.push(main.parent().map(Path::to_path_buf).unwrap_or_default());
        self.file = Rc::from(main.to_string_lossy().as_ref());
        self.bundle = Some(files.into_iter().collect());
        let out = self.exec(&src);
        self.dirs.pop();
        out
    }

    /// Calls a function value from outside the interpreter (e.g. a UI callback).
    #[cfg_attr(not(feature = "ui"), allow(dead_code))]
    pub fn call_fn(&mut self, f: &Value, args: Vec<Value>) -> Result<Value, String> {
        let (depth, line, file) = (self.depth, self.line, self.file.clone());
        let out = match self.call(f, args) {
            Ok(v) | Err(Ctl::Ret(v)) => Ok(v),
            Err(Ctl::Err(m)) => Err(self.describe(&m)),
            Err(Ctl::Break) | Err(Ctl::Next) => Err(self.describe("break/next outside a loop")),
        };
        self.depth = depth;
        self.line = line;
        self.file = file;
        out
    }

    fn open_window(&mut self, title: &str, size: (f64, f64), view: &Value) -> R {
        #[cfg(feature = "ui")]
        {
            let (depth, line, file) = (self.depth, self.line, self.file.clone());
            let size = (size.0 as f32, size.1 as f32);
            let ran = crate::ui::run(self, title, size, view.clone());
            self.depth = depth;
            self.line = line;
            self.file = file;
            match ran {
                Ok(()) => Ok(Value::Nil),
                Err(e) => err(e),
            }
        }
        #[cfg(not(feature = "ui"))]
        {
            let _ = (title, size, view);
            err("window: this build of arizona has no UI support")
        }
    }

    fn describe(&self, msg: &str) -> String {
        if self.file.is_empty() {
            format!("line {}: {msg}", self.line)
        } else {
            format!("{}:{}: {msg}", self.file, self.line)
        }
    }

    /// Loads (once) the module at `rel`, relative to the file being loaded.
    fn load_module(&mut self, rel: &str) -> R {
        let dir = self.dirs.last().cloned().unwrap_or_default();
        let path = module_path(&dir, rel);
        let key = if self.bundle.is_some() {
            normalize(&path)
        } else {
            match path.canonicalize() {
                Ok(k) => k,
                Err(e) => return err(format!("use {rel}: {e}")),
            }
        };
        if let Some(m) = self.modules.get(&key) {
            return Ok(m.clone());
        }
        if self.loading.contains(&key) {
            return err(format!("circular use of {rel}"));
        }
        let src = match &self.bundle {
            Some(files) => match files.get(&key) {
                Some(s) => s.clone(),
                None => return err(format!("use {rel}: not included in this program")),
            },
            None => match std::fs::read_to_string(&key) {
                Ok(s) => s,
                Err(e) => return err(format!("use {rel}: {e}")),
            },
        };
        let shown = path.to_string_lossy().into_owned();
        let prog = match parse(&src) {
            Ok(p) => p,
            Err(e) => return err(format!("{shown}: {e}")),
        };
        let env = Rc::new(RefCell::new(Env {
            vars: HashMap::new(),
            parent: Some(self.builtins.clone()),
        }));
        let saved_line = self.line;
        let saved_file = std::mem::replace(&mut self.file, Rc::from(shown.as_str()));
        self.loading.push(key.clone());
        self.dirs.push(key.parent().map(Path::to_path_buf).unwrap_or_default());
        let out = self.block(&prog, &env);
        self.dirs.pop();
        self.loading.pop();
        match out {
            Ok(_) | Err(Ctl::Ret(_)) => {}
            Err(Ctl::Break) | Err(Ctl::Next) => return err("break/next outside a loop"),
            // Keep file/line pointing at where the error happened.
            Err(e) => return Err(e),
        }
        self.line = saved_line;
        self.file = saved_file;
        let vars: BTreeMap<String, Value> = env
            .borrow()
            .vars
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let module = Value::Map(Rc::new(RefCell::new(vars)));
        self.modules.insert(key, module.clone());
        Ok(module)
    }

    /// Runs source in the global scope; returns the value of the last statement.
    pub fn run(&mut self, src: &str) -> Result<Value, String> {
        self.file = Rc::from("");
        self.exec(src)
    }

    fn exec(&mut self, src: &str) -> Result<Value, String> {
        let prog = match parse(src) {
            Ok(p) => p,
            Err(e) if self.file.is_empty() => return Err(e),
            Err(e) => return Err(format!("{}: {e}", self.file)),
        };
        let env = self.globals.clone();
        self.depth = 0;
        match self.block(&prog, &env) {
            Ok(v) | Err(Ctl::Ret(v)) => Ok(v),
            Err(Ctl::Err(m)) => Err(self.describe(&m)),
            Err(Ctl::Break) | Err(Ctl::Next) => Err(self.describe("break/next outside a loop")),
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
            StmtKind::Use(path, name) => {
                let module = self.load_module(path)?;
                env.borrow_mut().vars.insert(name.clone(), module);
                Ok(Value::Nil)
            }
            StmtKind::Fn(def) => {
                let f = Value::Fn(Rc::new(Closure {
                    def: def.clone(),
                    env: env.clone(),
                    file: self.file.clone(),
                }));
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
            Expr::Lambda(def) => Value::Fn(Rc::new(Closure {
                def: def.clone(),
                env: env.clone(),
                file: self.file.clone(),
            })),
            Expr::Try(body, handler) => {
                let (depth, line, file) = (self.depth, self.line, self.file.clone());
                match self.block(body, env) {
                    Err(Ctl::Err(msg)) => {
                        self.depth = depth;
                        self.line = line;
                        self.file = file;
                        match handler {
                            Some((name, stmts)) => {
                                env.borrow_mut().vars.insert(name.clone(), text(msg));
                                self.block(stmts, env)?
                            }
                            None => Value::Nil,
                        }
                    }
                    other => other?,
                }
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
                let saved_file = std::mem::replace(&mut self.file, c.file.clone());
                self.depth += 1;
                let out = self.block(&def.body, &env);
                self.depth -= 1;
                match out {
                    Ok(v) | Err(Ctl::Ret(v)) => {
                        self.file = saved_file;
                        Ok(v)
                    }
                    Err(Ctl::Break) | Err(Ctl::Next) => err("break/next outside a loop"),
                    // On error, keep the file where it happened for the message.
                    Err(e) => Err(e),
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
                items.sort_by(order);
                list(items)
            }
            // sort(list, key_fn)
            ("sort", [List(l), f]) => {
                let items = l.borrow().clone();
                let mut keyed = Vec::with_capacity(items.len());
                for x in items {
                    let k = self.call(f, vec![x.clone()])?;
                    keyed.push((k, x));
                }
                keyed.sort_by(|a, b| order(&a.0, &b.0));
                list(keyed.into_iter().map(|(_, x)| x).collect())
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
            // Reads one line from stdin (optional prompt); nil at end of input.
            ("input", []) | ("input", [Str(_)]) => {
                use std::io::{BufRead, Write};
                if let Some(Str(prompt)) = args.first() {
                    print!("{prompt}");
                    std::io::stdout().flush().ok();
                }
                let mut line = String::new();
                match std::io::stdin().lock().read_line(&mut line) {
                    Ok(n) if n > 0 => text(line.trim_end_matches(['\n', '\r'])),
                    _ => Nil,
                }
            }
            // Widgets are plain maps; `window` draws them.
            ("label", [v]) => widget("label", vec![("text", v.clone())]),
            ("heading", [v]) => widget("heading", vec![("text", v.clone())]),
            ("sep", []) => widget("sep", Vec::new()),
            ("button", [t, f]) => widget("button", vec![("text", t.clone()), ("on", f.clone())]),
            // field(value, on_change[, on_enter])
            ("field", [v, f]) => widget("field", vec![("value", v.clone()), ("on", f.clone())]),
            ("field", [v, f, enter]) => widget(
                "field",
                vec![("value", v.clone()), ("on", f.clone()), ("enter", enter.clone())],
            ),
            ("check", [t, v, f]) => widget(
                "check",
                vec![("text", t.clone()), ("value", v.clone()), ("on", f.clone())],
            ),
            ("slider", [v, Num(lo), Num(hi), f]) => widget(
                "slider",
                vec![("value", v.clone()), ("min", Num(*lo)), ("max", Num(*hi)), ("on", f.clone())],
            ),
            // row(a, b, c) or row([a, b, c])
            ("row", _) | ("col", _) => {
                let items = match args.as_slice() {
                    [List(_)] => args[0].clone(),
                    _ => list(args.clone()),
                };
                widget(name, vec![("items", items)])
            }
            ("window", [Str(t), f]) => self.open_window(t, (480.0, 360.0), f)?,
            ("window", [Str(t), Num(w), Num(h), f]) => self.open_window(t, (*w, *h), f)?,
            ("fail", [v]) => return err(v.to_string()),
            ("eprint", _) => {
                let parts: Vec<String> = args.iter().map(|v| v.to_string()).collect();
                eprintln!("{}", parts.join(" "));
                Nil
            }
            ("exit", []) | ("exit", [Num(_)]) => {
                let code = match args.first() {
                    Some(Num(n)) => *n as i32,
                    _ => 0,
                };
                std::io::stdout().flush().ok();
                std::process::exit(code)
            }
            ("args", []) => list(self.script_args.iter().map(|a| text(a)).collect()),
            ("env", [Str(k)]) => match std::env::var(&**k) {
                Ok(v) => text(v),
                Err(_) => Nil,
            },
            ("read", [Str(p)]) => text(io(p, std::fs::read_to_string(&**p))?),
            ("write", [Str(p), Str(t)]) => {
                io(p, std::fs::write(&**p, t.as_bytes()))?;
                Nil
            }
            ("append", [Str(p), Str(t)]) => {
                let opened = std::fs::OpenOptions::new().create(true).append(true).open(&**p);
                let mut f = io(p, opened)?;
                io(p, f.write_all(t.as_bytes()))?;
                Nil
            }
            ("exists", [Str(p)]) => Bool(Path::new(&**p).exists()),
            ("isdir", [Str(p)]) => Bool(Path::new(&**p).is_dir()),
            ("ls", [Str(p)]) => {
                let mut names = Vec::new();
                for entry in io(p, std::fs::read_dir(&**p))? {
                    let entry = io(p, entry)?;
                    names.push(entry.file_name().to_string_lossy().into_owned());
                }
                names.sort();
                list(names.iter().map(|n| text(n)).collect())
            }
            // Removes a file or an empty directory (never recursive).
            ("rm", [Str(p)]) => {
                let path = Path::new(&**p);
                let removed = if path.is_dir() {
                    std::fs::remove_dir(path)
                } else {
                    std::fs::remove_file(path)
                };
                io(p, removed)?;
                Nil
            }
            ("mkdir", [Str(p)]) => {
                io(p, std::fs::create_dir_all(&**p))?;
                Nil
            }
            // Runs a shell command; returns {code, out, err}.
            ("sh", [Str(cmd)]) => {
                let ran = std::process::Command::new("sh").arg("-c").arg(&**cmd).output();
                let o = io("sh", ran)?;
                let mut m = BTreeMap::new();
                m.insert("code".to_string(), Num(o.status.code().unwrap_or(-1) as f64));
                m.insert("out".to_string(), text(String::from_utf8_lossy(&o.stdout)));
                m.insert("err".to_string(), text(String::from_utf8_lossy(&o.stderr)));
                Map(Rc::new(RefCell::new(m)))
            }
            ("to_json", [v]) => {
                let mut out = String::new();
                to_json(v, &mut out, None, 0)?;
                text(out)
            }
            // to_json(value, indent_width) pretty-prints.
            ("to_json", [v, Num(n)]) => {
                let mut out = String::new();
                to_json(v, &mut out, Some(*n as usize), 0)?;
                text(out)
            }
            ("from_json", [Str(t)]) => match parse_json(t) {
                Ok(v) => v,
                Err(e) => return err(e),
            },
            ("now", []) => Num(SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs_f64())
                .unwrap_or(0.0)),
            ("sleep", [Num(n)]) => {
                std::thread::sleep(Duration::from_secs_f64(n.max(0.0)));
                Nil
            }
            ("rand", []) => {
                // xorshift64
                let mut x = self.rng;
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                self.rng = x;
                Num((x >> 11) as f64 / (1u64 << 53) as f64)
            }
            ("replace", [Str(t), Str(a), Str(b)]) => text(t.replace(&**a, b)),
            ("find", [Str(t), Str(sub)]) => match t.find(&**sub) {
                Some(byte) => Num(t[..byte].chars().count() as f64),
                None => Nil,
            },
            ("find", [List(l), v]) => {
                let pos = l.borrow().iter().position(|x| equal(x, v));
                match pos {
                    Some(k) => Num(k as f64),
                    None => Nil,
                }
            }
            ("starts", [Str(t), Str(p)]) => Bool(t.starts_with(&**p)),
            ("ends", [Str(t), Str(p)]) => Bool(t.ends_with(&**p)),
            ("lines", [Str(t)]) => list(t.lines().map(|l| text(l)).collect()),
            ("round", [Num(n)]) => Num(n.round()),
            ("round", [Num(n), Num(d)]) => {
                let k = 10f64.powi(*d as i32);
                Num((n * k).round() / k)
            }
            ("ceil", [Num(n)]) => Num(n.ceil()),
            ("pow", [Num(a), Num(b)]) => Num(a.powf(*b)),
            ("del", [Map(m), Str(k)]) => {
                let old = m.borrow_mut().remove(&**k);
                old.unwrap_or(Nil)
            }
            ("del", [List(l), Num(n)]) => {
                let mut items = l.borrow_mut();
                let len = items.len();
                let Some(k) = norm(*n, len) else {
                    return err(format!("index {n} out of range (len {len})"));
                };
                items.remove(k)
            }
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

fn widget(kind: &str, fields: Vec<(&str, Value)>) -> Value {
    let mut m = BTreeMap::new();
    m.insert("kind".to_string(), text(kind));
    for (k, v) in fields {
        m.insert(k.to_string(), v);
    }
    Value::Map(Rc::new(RefCell::new(m)))
}

/// Where `use rel` points, for a file in directory `dir`.
pub fn module_path(dir: &Path, rel: &str) -> PathBuf {
    let mut path = dir.join(rel);
    if path.extension().is_none() {
        path.set_extension("az");
    }
    path
}

/// Resolves `.` and `..` without touching the file system.
pub fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                if matches!(out.components().next_back(), Some(Component::Normal(_))) {
                    out.pop();
                } else {
                    out.push("..");
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// splitmix64 finalizer: spreads a clock-based seed over all 64 bits, so runs
/// started close together still get unrelated random sequences.
fn mix(seed: u64) -> u64 {
    let mut z = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

fn order(a: &Value, b: &Value) -> std::cmp::Ordering {
    match (a, b) {
        (Value::Num(x), Value::Num(y)) => x.partial_cmp(y).unwrap_or(std::cmp::Ordering::Equal),
        (Value::Str(x), Value::Str(y)) => x.cmp(y),
        _ => std::cmp::Ordering::Equal,
    }
}

fn io<T>(what: &str, r: std::io::Result<T>) -> Result<T, Ctl> {
    match r {
        Ok(v) => Ok(v),
        Err(e) => err(format!("{what}: {e}")),
    }
}

fn json_str(t: &str, out: &mut String) {
    out.push('"');
    for ch in t.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

fn to_json(v: &Value, out: &mut String, indent: Option<usize>, level: usize) -> Result<(), Ctl> {
    if level > 200 {
        return err("to_json: nesting too deep (cyclic value?)");
    }
    let newline = |out: &mut String, level: usize| {
        if let Some(width) = indent {
            out.push('\n');
            out.push_str(&" ".repeat(width * level));
        }
    };
    match v {
        Value::Nil => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Num(n) => {
            if n.is_finite() {
                out.push_str(&v.to_string());
            } else {
                out.push_str("null");
            }
        }
        Value::Str(t) => json_str(t, out),
        Value::List(l) => {
            let items = l.borrow();
            if items.is_empty() {
                out.push_str("[]");
                return Ok(());
            }
            out.push('[');
            for (k, item) in items.iter().enumerate() {
                if k > 0 {
                    out.push(',');
                }
                newline(out, level + 1);
                to_json(item, out, indent, level + 1)?;
            }
            newline(out, level);
            out.push(']');
        }
        Value::Map(m) => {
            let items = m.borrow();
            if items.is_empty() {
                out.push_str("{}");
                return Ok(());
            }
            out.push('{');
            for (k, (key, item)) in items.iter().enumerate() {
                if k > 0 {
                    out.push(',');
                }
                newline(out, level + 1);
                json_str(key, out);
                out.push(':');
                if indent.is_some() {
                    out.push(' ');
                }
                to_json(item, out, indent, level + 1)?;
            }
            newline(out, level);
            out.push('}');
        }
        Value::Fn(_) | Value::Builtin(_) => return err("to_json: cannot convert a fn"),
    }
    Ok(())
}

struct Json {
    c: Vec<char>,
    i: usize,
}

impl Json {
    fn peek(&self) -> Option<char> {
        self.c.get(self.i).copied()
    }

    fn ws(&mut self) {
        while self.peek().is_some_and(|ch| ch.is_whitespace()) {
            self.i += 1;
        }
    }

    fn bad(&self) -> String {
        format!("from_json: invalid json at position {}", self.i)
    }

    fn lit(&mut self, word: &str, v: Value) -> Result<Value, String> {
        let end = self.i + word.len();
        if end <= self.c.len() && self.c[self.i..end].iter().copied().eq(word.chars()) {
            self.i = end;
            Ok(v)
        } else {
            Err(self.bad())
        }
    }

    fn value(&mut self, depth: usize) -> Result<Value, String> {
        if depth > 200 {
            return Err("from_json: nesting too deep".to_string());
        }
        self.ws();
        match self.peek() {
            None => Err("from_json: unexpected end of input".to_string()),
            Some('n') => self.lit("null", Value::Nil),
            Some('t') => self.lit("true", Value::Bool(true)),
            Some('f') => self.lit("false", Value::Bool(false)),
            Some('"') => Ok(text(self.string()?)),
            Some('[') => {
                self.i += 1;
                let mut items = Vec::new();
                self.ws();
                if self.peek() == Some(']') {
                    self.i += 1;
                    return Ok(list(items));
                }
                loop {
                    items.push(self.value(depth + 1)?);
                    self.ws();
                    match self.peek() {
                        Some(',') => self.i += 1,
                        Some(']') => {
                            self.i += 1;
                            return Ok(list(items));
                        }
                        _ => return Err(self.bad()),
                    }
                }
            }
            Some('{') => {
                self.i += 1;
                let mut items = BTreeMap::new();
                self.ws();
                if self.peek() == Some('}') {
                    self.i += 1;
                    return Ok(Value::Map(Rc::new(RefCell::new(items))));
                }
                loop {
                    self.ws();
                    if self.peek() != Some('"') {
                        return Err(self.bad());
                    }
                    let key = self.string()?;
                    self.ws();
                    if self.peek() != Some(':') {
                        return Err(self.bad());
                    }
                    self.i += 1;
                    let item = self.value(depth + 1)?;
                    items.insert(key, item);
                    self.ws();
                    match self.peek() {
                        Some(',') => self.i += 1,
                        Some('}') => {
                            self.i += 1;
                            return Ok(Value::Map(Rc::new(RefCell::new(items))));
                        }
                        _ => return Err(self.bad()),
                    }
                }
            }
            Some(_) => self.number(),
        }
    }

    /// Parses a string starting at its opening quote.
    fn string(&mut self) -> Result<String, String> {
        self.i += 1;
        let mut out = String::new();
        loop {
            let Some(ch) = self.peek() else {
                return Err("from_json: unterminated string".to_string());
            };
            self.i += 1;
            if ch == '"' {
                return Ok(out);
            }
            if ch != '\\' {
                out.push(ch);
                continue;
            }
            let Some(esc) = self.peek() else {
                return Err("from_json: unterminated string".to_string());
            };
            self.i += 1;
            match esc {
                'n' => out.push('\n'),
                't' => out.push('\t'),
                'r' => out.push('\r'),
                'b' => out.push('\u{8}'),
                'f' => out.push('\u{c}'),
                'u' => {
                    let mut code = self.hex4()?;
                    let pair = (0xD800..0xDC00).contains(&code)
                        && self.peek() == Some('\\')
                        && self.c.get(self.i + 1) == Some(&'u');
                    if pair {
                        self.i += 2;
                        let low = self.hex4()?;
                        code = 0x10000 + ((code - 0xD800) << 10) + (low.wrapping_sub(0xDC00) & 0x3FF);
                    }
                    out.push(char::from_u32(code).unwrap_or('\u{fffd}'));
                }
                other => out.push(other),
            }
        }
    }

    fn hex4(&mut self) -> Result<u32, String> {
        let end = self.i + 4;
        if end > self.c.len() {
            return Err(self.bad());
        }
        let digits: String = self.c[self.i..end].iter().collect();
        match u32::from_str_radix(&digits, 16) {
            Ok(n) => {
                self.i = end;
                Ok(n)
            }
            Err(_) => Err(self.bad()),
        }
    }

    fn number(&mut self) -> Result<Value, String> {
        let start = self.i;
        while self
            .peek()
            .is_some_and(|ch| matches!(ch, '0'..='9' | '-' | '+' | '.' | 'e' | 'E'))
        {
            self.i += 1;
        }
        let digits: String = self.c[start..self.i].iter().collect();
        match digits.parse::<f64>() {
            Ok(n) => Ok(Value::Num(n)),
            Err(_) => {
                self.i = start;
                Err(self.bad())
            }
        }
    }
}

fn parse_json(src: &str) -> Result<Value, String> {
    let mut j = Json { c: src.chars().collect(), i: 0 };
    let v = j.value(0)?;
    j.ws();
    if j.i < j.c.len() {
        return Err(j.bad());
    }
    Ok(v)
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
    fn try_catch_and_fail() {
        let src = "fn half(n) {\n  if n % 2 == 1 { fail(\"odd: {n}\") }\n  n / 2\n}\nprint(try { half(8) } catch e { e })\nprint(try { half(7) } catch e { \"caught \" + e })\nprint(try { [1][5] })\nprint(try { 1 / 0 } catch e { e })";
        assert_eq!(out(src), "4\ncaught odd: 7\nnil\ndivision by zero\n");
        assert_eq!(fails("fail(\"boom\")"), "line 1: boom");
    }

    #[test]
    fn json_round_trip() {
        let src = "v = from_json(\"\\{\\\"b\\\": [1, 2.5, true, null, \\\"x\\\\ny\\\"], \\\"a\\\": \\{\\}\\}\")\nprint(v.b[1], v.b[3], len(v.a))\nprint(to_json(v))\nprint(from_json(to_json(v)) == v)\nprint(to_json({k: [1]}, 2))";
        assert_eq!(
            out(src),
            "2.5 nil 0\n{\"a\":{},\"b\":[1,2.5,true,null,\"x\\ny\"]}\ntrue\n{\n  \"k\": [\n    1\n  ]\n}\n"
        );
        assert!(fails("from_json(\"[1,\")").contains("from_json"));
    }

    #[test]
    fn files_and_modules() {
        let dir = std::env::temp_dir().join(format!("arizona_test_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let d = dir.to_string_lossy();
        std::fs::write(
            dir.join("shapes.az"),
            "pi = 3\nfn area(r) = pi * r * r\nfn broken() = nope\n",
        )
        .unwrap();
        let main = dir.join("main.az");
        std::fs::write(
            &main,
            format!(
                "use shapes\nprint(shapes.area(2), shapes.pi)\nwrite(\"{d}/a.txt\", \"one\\n\")\nappend(\"{d}/a.txt\", \"two\\n\")\nprint(lines(read(\"{d}/a.txt\")), exists(\"{d}/a.txt\"), has(ls(\"{d}\"), \"a.txt\"))\nrm(\"{d}/a.txt\")\nprint(exists(\"{d}/a.txt\"), try {{ read(\"{d}/a.txt\") }})\nshapes.broken()\n"
            ),
        )
        .unwrap();
        let mut it = Interp::new();
        it.capture = Some(String::new());
        let result = it.run_file(&main.to_string_lossy());
        let printed = it.capture.clone().unwrap();
        std::fs::remove_dir_all(&dir).ok();
        assert_eq!(printed, "12 3\n[\"one\", \"two\"] true true\nfalse nil\n");
        let e = result.err().expect("expected an error");
        assert!(e.ends_with("shapes.az:3: undefined: nope"), "{e}");
    }

    #[test]
    fn text_and_list_helpers() {
        let src = "print(replace(\"a-b-c\", \"-\", \"+\"), find(\"hello\", \"ll\"), find([5, 6], 6), starts(\"abc\", \"ab\"), ends(\"abc\", \"x\"))\nprint(round(3.14159, 2), round(2.5), ceil(1.2), pow(2, 10))\nm = {a: 1, b: 2}\ndel(m, \"a\")\nxs = [3, 1, 2]\ndel(xs, 0)\nprint(m, xs, sort([\"bb\", \"a\", \"ccc\"], w -> 0 - len(w)))\nprint(sh(\"echo hi\").out, sh(\"exit 3\").code)";
        assert_eq!(
            out(src),
            "a+b+c 2 1 true false\n3.14 3 2 1024\n{b: 2} [1, 2] [\"ccc\", \"bb\", \"a\"]\nhi\n 3\n"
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
