//! Telemetry values per satellite: a subset of Kaitai Struct, enough for the SatNOGS decoders'
//! layouts (`.ksy`, downloaded by the user, never bundled). Supported: `meta/endian`, `seq` with
//! integers (`u1`…`s8`, `le`/`be`), floats, bit fields (`bN`, big-endian), `str`/`strz`, byte arrays,
//! user types, `size`/`size-eos`, `contents`, `terminator`, `repeat` (eos, expr, until), `if`,
//! `switch-on`, `process` (ror, rol, xor), `enum`, `valid`, and `instances` with `value:`
//! expressions. Anything else gives an error for that field; a broken layout or frame never panics.
//! Values parsed before an error are kept.
//!
//! The values shown are the layout's `:field name: path` lines (the SatNOGS convention), else every
//! value parsed.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use yaml_rust2::{Yaml, YamlLoader};

type R<T> = Result<T, String>;

/// Repeats, array sizes and nesting stop here, so a hostile layout cannot run away.
const MAX_ITEMS: usize = 100_000;
const MAX_DEPTH: usize = 64;

/// A parsed `.ksy` layout.
pub struct Layout {
    root: Yaml,
    types: HashMap<String, Yaml>,
    enums: HashMap<String, Vec<(i64, String)>>,
    /// (name, path) from the `:field` lines of the top-level `doc`.
    fields: Vec<(String, String)>,
}

/// The values of one frame, and the first error (the values parsed before it are kept).
#[derive(Debug, Default)]
pub struct Decoded {
    pub values: Vec<(String, String)>,
    pub error: Option<String>,
}

impl Layout {
    pub fn parse(text: &str) -> R<Self> {
        let docs = YamlLoader::load_from_str(text).map_err(|e| format!("not a layout: {e}"))?;
        let root = docs.into_iter().next().filter(|d| d.as_hash().is_some()).ok_or("not a layout")?;
        if root["seq"].as_vec().is_none() {
            return Err("not a Kaitai layout (no seq)".into());
        }
        let (mut types, mut enums) = (HashMap::new(), HashMap::new());
        collect(&root, &mut types, &mut enums);
        let fields = root["doc"]
            .as_str()
            .unwrap_or("")
            .lines()
            .filter_map(|l| l.trim().strip_prefix(":field "))
            .filter_map(|l| l.split_once(':'))
            .map(|(n, p)| (n.trim().to_string(), p.trim().to_string()))
            .collect();
        Ok(Self { root, types, enums, fields })
    }

    pub fn decode(&self, data: &[u8]) -> Decoded {
        let p = P { l: self, root: RefCell::new(Weak::new()), err: RefCell::new(None), depth: Cell::new(0) };
        let mut s = Stream { d: data.to_vec(), pos: 0, bits: 0, nbits: 0 };
        let root = p.parse_type("", &mut s, Weak::new(), false);
        let mut values = Vec::new();
        if self.fields.is_empty() {
            p.walk(&root, "", &mut values);
        } else {
            for (name, path) in &self.fields {
                // Fields of other frame types (another switch case) are simply not there.
                if let Ok(v) = parse_expr(path).and_then(|e| p.eval(&e, &root, None)) {
                    values.push((name.clone(), fmt(&v)));
                }
            }
        }
        Decoded { values, error: p.err.into_inner() }
    }
}

fn collect(y: &Yaml, types: &mut HashMap<String, Yaml>, enums: &mut HashMap<String, Vec<(i64, String)>>) {
    if let Some(h) = y["enums"].as_hash() {
        for (k, v) in h {
            let Some(name) = k.as_str() else { continue };
            let members = v
                .as_hash()
                .into_iter()
                .flatten()
                .filter_map(|(n, m)| Some((n.as_i64()?, m.as_str().or(m["id"].as_str())?.to_string())))
                .collect();
            enums.entry(name.to_string()).or_insert(members);
        }
    }
    if let Some(h) = y["types"].as_hash() {
        for (k, v) in h {
            if let Some(name) = k.as_str() {
                types.entry(name.to_string()).or_insert_with(|| v.clone());
                collect(v, types, enums);
            }
        }
    }
}

#[derive(Clone, Debug)]
enum Val {
    Int(i64),
    Float(f64),
    Bool(bool),
    Str(String),
    Bytes(Vec<u8>),
    Arr(Vec<Val>),
    Obj(Rc<Obj>),
    /// Value and member name.
    Enum(i64, String),
    /// `_io`: size and position.
    Io(usize, usize),
}

#[derive(Debug)]
struct Obj {
    /// Type name ("" for the top level).
    ty: String,
    fields: RefCell<Vec<(String, Val)>>,
    instances: RefCell<Vec<(String, Val)>>,
    parent: Weak<Obj>,
    io: Cell<(usize, usize)>,
}

struct Stream {
    d: Vec<u8>,
    pos: usize,
    bits: u64,
    nbits: u32,
}

impl Stream {
    fn bytes(&mut self, n: usize) -> R<Vec<u8>> {
        self.nbits = 0;
        if n > self.d.len() - self.pos {
            return Err(format!("frame too short: {n} bytes wanted, {} left", self.d.len() - self.pos));
        }
        self.pos += n;
        Ok(self.d[self.pos - n..self.pos].to_vec())
    }

    fn rest(&mut self) -> Vec<u8> {
        self.bytes(self.d.len() - self.pos).unwrap_or_default()
    }

    fn until(&mut self, term: u8, include: bool) -> Vec<u8> {
        self.nbits = 0;
        let rest = &self.d[self.pos..];
        let end = rest.iter().position(|&b| b == term);
        let out = rest[..end.map_or(rest.len(), |e| e + include as usize)].to_vec();
        self.pos += end.map_or(rest.len(), |e| e + 1);
        out
    }

    fn bits(&mut self, n: u32) -> R<u64> {
        if n == 0 || n > 56 {
            return Err(format!("b{n} is not supported"));
        }
        while self.nbits < n {
            let b = *self.d.get(self.pos).ok_or("frame too short")?;
            self.pos += 1;
            self.bits = (self.bits << 8) | b as u64;
            self.nbits += 8;
        }
        self.nbits -= n;
        let v = self.bits >> self.nbits;
        self.bits &= (1u64 << self.nbits) - 1;
        Ok(v)
    }

    fn eof(&self) -> bool {
        self.pos >= self.d.len() && self.nbits == 0
    }
}

struct P<'a> {
    l: &'a Layout,
    root: RefCell<Weak<Obj>>,
    err: RefCell<Option<String>>,
    depth: Cell<usize>,
}

impl P<'_> {
    fn spec(&self, ty: &str) -> &Yaml {
        if ty.is_empty() { &self.l.root } else { &self.l.types[ty] }
    }

    fn fail(&self, e: String) {
        self.err.borrow_mut().get_or_insert(e);
    }

    fn failed(&self) -> bool {
        self.err.borrow().is_some()
    }

    fn parse_type(&self, ty: &str, s: &mut Stream, parent: Weak<Obj>, le: bool) -> Rc<Obj> {
        let obj = Rc::new(Obj { ty: ty.into(), fields: Default::default(), instances: Default::default(), parent, io: Cell::new((s.d.len(), s.pos)) });
        if self.root.borrow().upgrade().is_none() {
            *self.root.borrow_mut() = Rc::downgrade(&obj);
        }
        if self.depth.get() > MAX_DEPTH {
            self.fail("layout nested too deep".into());
            return obj;
        }
        self.depth.set(self.depth.get() + 1);
        let spec = self.spec(ty);
        let le = match spec["meta"]["endian"].as_str() {
            Some("le") => true,
            Some("be") => false,
            _ => le,
        };
        for a in spec["seq"].as_vec().into_iter().flatten() {
            if self.failed() {
                break;
            }
            obj.io.set((s.d.len(), s.pos));
            let id = a["id"].as_str().unwrap_or("_unnamed");
            match self.attr(&obj, a, s, le) {
                Ok(Some(v)) => obj.fields.borrow_mut().push((id.into(), v)),
                Ok(None) => {}
                Err(e) => self.fail(format!("{id}: {e}")),
            }
        }
        self.depth.set(self.depth.get() - 1);
        obj
    }

    /// One `seq` entry: `None` when its `if` is false.
    fn attr(&self, obj: &Rc<Obj>, a: &Yaml, s: &mut Stream, le: bool) -> R<Option<Val>> {
        if let Some(c) = expr_of(&a["if"])
            && !truth(&self.eval(&parse_expr(&c)?, obj, None)?)
        {
            return Ok(None);
        }
        let v = match a["repeat"].as_str() {
            None => return self.one(obj, a, s, le),
            Some("expr") => {
                let n = int(&self.eval_y(&a["repeat-expr"], obj, None)?)?;
                let n = usize::try_from(n).ok().filter(|&n| n <= MAX_ITEMS).ok_or("repeat count out of range")?;
                let mut out = Vec::with_capacity(n);
                for _ in 0..n {
                    out.extend(self.one(obj, a, s, le)?);
                    if self.failed() {
                        break;
                    }
                }
                Val::Arr(out)
            }
            Some("eos") => {
                let mut out = Vec::new();
                while !s.eof() && out.len() < MAX_ITEMS && !self.failed() {
                    let at = s.pos;
                    out.extend(self.one(obj, a, s, le)?);
                    if s.pos == at {
                        break;
                    }
                }
                Val::Arr(out)
            }
            Some("until") => {
                let cond = parse_expr(&expr_of(&a["repeat-until"]).ok_or("repeat-until missing")?)?;
                let mut out = Vec::new();
                loop {
                    let Some(v) = self.one(obj, a, s, le)? else { break };
                    let done = self.failed() || truth(&self.eval(&cond, obj, Some(&v))?);
                    out.push(v);
                    if done || out.len() >= MAX_ITEMS || s.eof() {
                        break;
                    }
                }
                Val::Arr(out)
            }
            Some(r) => return Err(format!("repeat: {r} is not supported")),
        };
        Ok(Some(v))
    }

    /// One value of a `seq` entry: `None` for a switch with no matching case (and no size).
    fn one(&self, obj: &Rc<Obj>, a: &Yaml, s: &mut Stream, le: bool) -> R<Option<Val>> {
        let Some(v) = self.one_raw(obj, a, s, le)? else { return Ok(None) };
        let v = match (&v, a["enum"].as_str()) {
            (Val::Int(n), Some(e)) => self.enum_val(e, *n),
            _ => v,
        };
        self.check_valid(obj, &a["valid"], &v)?;
        Ok(Some(v))
    }

    fn one_raw(&self, obj: &Rc<Obj>, a: &Yaml, s: &mut Stream, le: bool) -> R<Option<Val>> {
        if !a["contents"].is_badvalue() {
            let want: Vec<u8> = match &a["contents"] {
                Yaml::String(t) => t.as_bytes().to_vec(),
                Yaml::Array(v) => v
                    .iter()
                    .flat_map(|x| match x {
                        Yaml::Integer(n) => vec![*n as u8],
                        Yaml::String(t) => t.as_bytes().to_vec(),
                        _ => vec![],
                    })
                    .collect(),
                _ => return Err("contents not understood".into()),
            };
            let got = s.bytes(want.len())?;
            return if got == want { Ok(Some(Val::Bytes(got))) } else { Err(format!("expected contents {}", hex(&want))) };
        }
        let ty: Option<String> = match &a["type"] {
            Yaml::String(t) => Some(t.clone()),
            Yaml::Hash(_) => {
                let on = self.eval_y(&a["type"]["switch-on"], obj, None)?;
                let mut pick = None;
                for (k, t) in a["type"]["cases"].as_hash().into_iter().flatten() {
                    let hit = matches!(k, Yaml::String(x) if x == "_") || same(&self.eval_y(k, obj, None)?, &on);
                    if hit {
                        pick = t.as_str().map(str::to_string);
                        if !matches!(k, Yaml::String(x) if x == "_") {
                            break;
                        }
                    }
                }
                pick
            }
            _ => None,
        };
        let sized = if a["size-eos"].as_bool() == Some(true) {
            Some(s.rest())
        } else if !a["size"].is_badvalue() {
            let n = int(&self.eval_y(&a["size"], obj, None)?)?;
            Some(s.bytes(usize::try_from(n).map_err(|_| "negative size")?)?)
        } else {
            None
        };
        let sized = match (sized, a["process"].as_str()) {
            (Some(b), Some(p)) => Some(self.process(obj, p, b)?),
            (b, None) => b,
            (None, Some(_)) => return Err("process needs a size".into()),
        };
        let Some(ty) = ty else {
            return match sized {
                Some(b) => Ok(Some(Val::Bytes(b))),
                None => match a["terminator"].as_i64() {
                    Some(t) => Ok(Some(Val::Bytes(s.until(t as u8, a["include"].as_bool() == Some(true))))),
                    // A switch with no matching case and no size: nothing to read, as Kaitai does.
                    None if a["type"].as_hash().is_some() => Ok(None),
                    None => Err("no type and no size".into()),
                },
            };
        };
        if ty == "str" || ty == "strz" {
            let term = a["terminator"].as_i64().or((ty == "strz").then_some(0));
            let mut b = match (sized, term) {
                (Some(mut b), Some(t)) => {
                    if let Some(i) = b.iter().position(|&x| x == t as u8) {
                        b.truncate(i);
                    }
                    b
                }
                (Some(b), None) => b,
                (None, Some(t)) => s.until(t as u8, false),
                (None, None) => return Err("str needs a size or terminator".into()),
            };
            if let Some(p) = a["pad-right"].as_i64() {
                while b.last() == Some(&(p as u8)) {
                    b.pop();
                }
            }
            return Ok(Some(Val::Str(String::from_utf8_lossy(&b).into_owned())));
        }
        if let Some(p) = prim(&ty, le) {
            // Inside a size, the value reads from those bytes.
            return match sized {
                Some(b) => read_prim(p, &mut Stream { d: b, pos: 0, bits: 0, nbits: 0 }).map(Some),
                None => read_prim(p, s).map(Some),
            };
        }
        if ty.contains('(') || !self.l.types.contains_key(&ty) {
            return Err(format!("type {ty} is not supported"));
        }
        let child = match sized {
            Some(b) => self.parse_type(&ty, &mut Stream { d: b, pos: 0, bits: 0, nbits: 0 }, Rc::downgrade(obj), le),
            None => self.parse_type(&ty, s, Rc::downgrade(obj), le),
        };
        Ok(Some(Val::Obj(child)))
    }

    fn process(&self, obj: &Rc<Obj>, p: &str, mut b: Vec<u8>) -> R<Vec<u8>> {
        let (name, arg) = p.split_once('(').ok_or_else(|| format!("process {p} is not supported"))?;
        let arg = self.eval(&parse_expr(arg.trim_end_matches(')'))?, obj, None)?;
        match (name.trim(), arg) {
            ("ror", Val::Int(n)) => b.iter_mut().for_each(|x| *x = x.rotate_right(n as u32 % 8)),
            ("rol", Val::Int(n)) => b.iter_mut().for_each(|x| *x = x.rotate_left(n as u32 % 8)),
            ("xor", Val::Int(k)) => b.iter_mut().for_each(|x| *x ^= k as u8),
            ("xor", Val::Bytes(k)) if !k.is_empty() => b.iter_mut().zip(k.iter().cycle()).for_each(|(x, k)| *x ^= k),
            _ => return Err(format!("process {p} is not supported")),
        }
        Ok(b)
    }

    fn check_valid(&self, obj: &Rc<Obj>, v: &Yaml, got: &Val) -> R<()> {
        let ok = match v {
            Yaml::BadValue => true,
            Yaml::Hash(_) => {
                let cmp = |k: &str, want: std::cmp::Ordering| -> R<bool> {
                    if v[k].is_badvalue() {
                        return Ok(true);
                    }
                    Ok(order(got, &self.eval_y(&v[k], obj, None)?)? != want)
                };
                let any = match v["any-of"].as_vec() {
                    Some(l) => l.iter().try_fold(false, |acc, w| Ok::<_, String>(acc || same(got, &self.eval_y(w, obj, None)?)))?,
                    None => true,
                };
                let expr = match expr_of(&v["expr"]) {
                    Some(e) => truth(&self.eval(&parse_expr(&e)?, obj, Some(got))?),
                    None => true,
                };
                let eq = v["eq"].is_badvalue() || same(got, &self.eval_y(&v["eq"], obj, None)?);
                any && expr && eq && cmp("min", std::cmp::Ordering::Less)? && cmp("max", std::cmp::Ordering::Greater)?
            }
            w => same(got, &self.eval_y(w, obj, None)?),
        };
        if ok { Ok(()) } else { Err(format!("{} is not valid for this layout", fmt(got))) }
    }

    fn enum_val(&self, e: &str, n: i64) -> Val {
        let name = e.rsplit("::").next().unwrap_or(e);
        let m = self.l.enums.get(name).and_then(|m| m.iter().find(|(v, _)| *v == n)).map(|(_, s)| s.clone());
        Val::Enum(n, m.unwrap_or_else(|| n.to_string()))
    }

    /// A YAML scalar as a value: numbers as they are, text as an expression.
    fn eval_y(&self, y: &Yaml, obj: &Rc<Obj>, under: Option<&Val>) -> R<Val> {
        match y {
            Yaml::Integer(n) => Ok(Val::Int(*n)),
            Yaml::Real(r) => r.parse().map(Val::Float).map_err(|_| format!("bad number {r}")),
            Yaml::Boolean(b) => Ok(Val::Bool(*b)),
            Yaml::String(e) => self.eval(&parse_expr(e)?, obj, under),
            _ => Err("missing value".into()),
        }
    }

    fn get(&self, obj: &Rc<Obj>, name: &str) -> R<Val> {
        match name {
            "_root" => return self.root.borrow().upgrade().map(Val::Obj).ok_or_else(|| "no _root".into()),
            "_parent" => return obj.parent.upgrade().map(Val::Obj).ok_or_else(|| "no _parent".into()),
            "_io" => return Ok(Val::Io(obj.io.get().0, obj.io.get().1)),
            _ => {}
        }
        if let Some(v) = obj.fields.borrow().iter().find(|(n, _)| n == name) {
            return Ok(v.1.clone());
        }
        if let Some(v) = obj.instances.borrow().iter().find(|(n, _)| n == name) {
            return Ok(v.1.clone());
        }
        let i = &self.spec(&obj.ty)["instances"][name];
        if i.is_badvalue() {
            return Err(format!("no {name}"));
        }
        let e = expr_of(&i["value"]).ok_or_else(|| format!("{name}: only value instances are supported"))?;
        if self.depth.get() > MAX_DEPTH {
            return Err("instances nested too deep".into());
        }
        self.depth.set(self.depth.get() + 1);
        let v = parse_expr(&e).and_then(|e| self.eval(&e, obj, None));
        self.depth.set(self.depth.get() - 1);
        let v = match (v?, i["enum"].as_str()) {
            (Val::Int(n), Some(en)) => self.enum_val(en, n),
            (v, _) => v,
        };
        obj.instances.borrow_mut().push((name.into(), v.clone()));
        Ok(v)
    }

    fn eval(&self, e: &E, obj: &Rc<Obj>, under: Option<&Val>) -> R<Val> {
        Ok(match e {
            E::Lit(v) => v.clone(),
            E::Name(n) if n == "_" => under.cloned().ok_or("_ outside repeat-until")?,
            E::Name(n) => self.get(obj, n)?,
            E::Enum(en, m) => {
                let n = self.l.enums.get(en).and_then(|l| l.iter().find(|(_, s)| s == m)).ok_or_else(|| format!("no {en}::{m}"))?.0;
                Val::Enum(n, m.clone())
            }
            E::List(l) => Val::Arr(l.iter().map(|x| self.eval(x, obj, under)).collect::<R<_>>()?),
            E::Attr(x, name) => match self.eval(x, obj, under)? {
                Val::Obj(o) => self.get(&o, name)?,
                v => method(v, name, &[])?,
            },
            E::Call(x, name, args) => {
                let v = self.eval(x, obj, under)?;
                let args = args.iter().map(|a| self.eval(a, obj, under)).collect::<R<Vec<_>>>()?;
                method(v, name, &args)?
            }
            E::Index(x, i) => {
                let i = usize::try_from(int(&self.eval(i, obj, under)?)?).map_err(|_| "negative index")?;
                match self.eval(x, obj, under)? {
                    Val::Arr(a) => a.get(i).cloned().ok_or("index out of range")?,
                    Val::Bytes(b) => Val::Int(*b.get(i).ok_or("index out of range")? as i64),
                    _ => return Err("index of a non-array".into()),
                }
            }
            E::Un(op, x) => {
                let v = self.eval(x, obj, under)?;
                match (*op, v) {
                    ("not", v) => Val::Bool(!truth(&v)),
                    ("-", Val::Float(f)) => Val::Float(-f),
                    ("-", v) => Val::Int(int(&v)?.wrapping_neg()),
                    (_, v) => Val::Int(!int(&v)?),
                }
            }
            E::Tern(c, a, b) => {
                if truth(&self.eval(c, obj, under)?) {
                    self.eval(a, obj, under)?
                } else {
                    self.eval(b, obj, under)?
                }
            }
            E::Bin("and", a, b) => Val::Bool(truth(&self.eval(a, obj, under)?) && truth(&self.eval(b, obj, under)?)),
            E::Bin("or", a, b) => Val::Bool(truth(&self.eval(a, obj, under)?) || truth(&self.eval(b, obj, under)?)),
            E::Bin(op, a, b) => binary(op, self.eval(a, obj, under)?, self.eval(b, obj, under)?)?,
        })
    }

    /// Every value parsed (and every value instance), as dotted paths.
    fn walk(&self, obj: &Rc<Obj>, prefix: &str, out: &mut Vec<(String, String)>) {
        let fields = obj.fields.borrow().clone();
        let mut add = |name: String, v: &Val| match v {
            Val::Obj(o) => self.walk(o, &format!("{name}."), out),
            Val::Arr(a) if a.iter().any(|v| matches!(v, Val::Obj(_))) => {
                for (i, v) in a.iter().enumerate() {
                    if let Val::Obj(o) = v {
                        self.walk(o, &format!("{name}[{i}]."), out);
                    }
                }
            }
            v => out.push((name, fmt(v))),
        };
        for (n, v) in &fields {
            add(format!("{prefix}{n}"), v);
        }
        let names: Vec<String> = self.spec(&obj.ty)["instances"].as_hash().into_iter().flatten().filter_map(|(k, _)| k.as_str().map(str::to_string)).collect();
        for n in names {
            if let Ok(v) = self.get(obj, &n) {
                add(format!("{prefix}{n}"), &v);
            }
        }
    }
}

/// (kind, size in bytes or bits, little-endian) when `ty` is a primitive type.
fn prim(ty: &str, le: bool) -> Option<(char, u32, bool)> {
    let (base, le) = match (ty.strip_suffix("le"), ty.strip_suffix("be")) {
        (Some(b), _) if b.len() > 1 => (b, true),
        (_, Some(b)) if b.len() > 1 => (b, false),
        _ => (ty, le),
    };
    let kind = base.chars().next()?;
    let n: u32 = base.get(1..)?.parse().ok()?;
    let ok = match kind {
        'u' | 's' => matches!(n, 1 | 2 | 4 | 8),
        'f' => matches!(n, 4 | 8),
        'b' => ty == base,
        _ => false,
    };
    ok.then_some((kind, n, le))
}

fn read_prim((kind, n, le): (char, u32, bool), s: &mut Stream) -> R<Val> {
    if kind == 'b' {
        let v = s.bits(n)?;
        return Ok(if n == 1 { Val::Bool(v == 1) } else { Val::Int(v as i64) });
    }
    let mut b = s.bytes(n as usize)?;
    if le {
        b.reverse();
    }
    let u = b.iter().fold(0u64, |a, &x| (a << 8) | x as u64);
    Ok(match kind {
        'u' => Val::Int(u as i64),
        's' => Val::Int(((u << (64 - 8 * n)) as i64) >> (64 - 8 * n)),
        _ if n == 4 => Val::Float(f32::from_bits(u as u32) as f64),
        _ => Val::Float(f64::from_bits(u)),
    })
}

fn method(v: Val, name: &str, args: &[Val]) -> R<Val> {
    Ok(match (name, v) {
        ("size" | "pos", Val::Io(size, pos)) => Val::Int((if name == "size" { size } else { pos }) as i64),
        ("eof", Val::Io(size, pos)) => Val::Bool(pos >= size),
        ("length" | "size", Val::Str(s)) => Val::Int(s.chars().count() as i64),
        ("length" | "size", Val::Bytes(b)) => Val::Int(b.len() as i64),
        ("length" | "size", Val::Arr(a)) => Val::Int(a.len() as i64),
        ("to_i", Val::Str(s)) => {
            let base = args.first().map_or(Ok(10), int)? as u32;
            Val::Int(i64::from_str_radix(s.trim(), base).map_err(|_| format!("{s} is not a number"))?)
        }
        ("to_i", Val::Float(f)) => Val::Int(f as i64),
        ("to_i", v) => Val::Int(int(&v)?),
        ("to_s", Val::Bytes(b)) => Val::Str(String::from_utf8_lossy(&b).into_owned()),
        ("to_s", v) => Val::Str(fmt(&v)),
        ("first" | "last" | "min" | "max", Val::Bytes(b)) => method(Val::Arr(b.into_iter().map(|x| Val::Int(x as i64)).collect()), name, args)?,
        ("first", Val::Arr(a)) => a.into_iter().next().ok_or("empty array")?,
        ("last", Val::Arr(a)) => a.into_iter().last().ok_or("empty array")?,
        ("min" | "max", Val::Arr(a)) => {
            let mut it = a.into_iter();
            let mut best = it.next().ok_or("empty array")?;
            for x in it {
                let o = order(&x, &best)?;
                if (name == "min" && o.is_lt()) || (name == "max" && o.is_gt()) {
                    best = x;
                }
            }
            best
        }
        ("reverse", Val::Str(s)) => Val::Str(s.chars().rev().collect()),
        ("reverse", Val::Arr(mut a)) => {
            a.reverse();
            Val::Arr(a)
        }
        ("reverse", Val::Bytes(mut b)) => {
            b.reverse();
            Val::Bytes(b)
        }
        (n, v) => return Err(format!(".{n} on {} is not supported", fmt(&v))),
    })
}

fn int(v: &Val) -> R<i64> {
    match v {
        Val::Int(n) | Val::Enum(n, _) => Ok(*n),
        Val::Bool(b) => Ok(*b as i64),
        v => Err(format!("{} is not a whole number", fmt(v))),
    }
}

fn truth(v: &Val) -> bool {
    match v {
        Val::Bool(b) => *b,
        Val::Int(n) | Val::Enum(n, _) => *n != 0,
        Val::Float(f) => *f != 0.0,
        _ => true,
    }
}

fn num(v: &Val) -> Option<f64> {
    match v {
        Val::Float(f) => Some(*f),
        v => int(v).ok().map(|n| n as f64),
    }
}

fn order(a: &Val, b: &Val) -> R<std::cmp::Ordering> {
    match (a, b) {
        (Val::Str(x), Val::Str(y)) => Ok(x.cmp(y)),
        (Val::Bytes(x), Val::Bytes(y)) => Ok(x.cmp(y)),
        (Val::Int(_) | Val::Enum(..) | Val::Bool(_), Val::Int(_) | Val::Enum(..) | Val::Bool(_)) => Ok(int(a)?.cmp(&int(b)?)),
        _ => match (num(a), num(b)) {
            (Some(x), Some(y)) => x.partial_cmp(&y).ok_or_else(|| "NaN".into()),
            _ => Err(format!("cannot compare {} and {}", fmt(a), fmt(b))),
        },
    }
}

fn same(a: &Val, b: &Val) -> bool {
    match (a, b) {
        (Val::Bytes(x), Val::Arr(y)) | (Val::Arr(y), Val::Bytes(x)) => x.len() == y.len() && x.iter().zip(y).all(|(p, q)| int(q).ok() == Some(*p as i64)),
        _ => order(a, b).is_ok_and(|o| o.is_eq()),
    }
}

fn binary(op: &str, a: Val, b: Val) -> R<Val> {
    use std::cmp::Ordering::*;
    let cmp = |want: &[std::cmp::Ordering]| order(&a, &b).map(|o| Val::Bool(want.contains(&o)));
    match op {
        "==" => return Ok(Val::Bool(same(&a, &b))),
        "!=" => return Ok(Val::Bool(!same(&a, &b))),
        "<" => return cmp(&[Less]),
        "<=" => return cmp(&[Less, Equal]),
        ">" => return cmp(&[Greater]),
        ">=" => return cmp(&[Greater, Equal]),
        _ => {}
    }
    if let (Val::Str(x), Val::Str(y), "+") = (&a, &b, op) {
        return Ok(Val::Str(format!("{x}{y}")));
    }
    if matches!(a, Val::Float(_)) || matches!(b, Val::Float(_)) {
        let (x, y) = (num(&a).ok_or("not a number")?, num(&b).ok_or("not a number")?);
        return Ok(Val::Float(match op {
            "+" => x + y,
            "-" => x - y,
            "*" => x * y,
            "/" => x / y,
            "%" => x.rem_euclid(y),
            _ => return Err(format!("{op} on a fraction")),
        }));
    }
    let (x, y) = (int(&a)?, int(&b)?);
    let zero = || if y == 0 { Err("division by zero".to_string()) } else { Ok(()) };
    Ok(Val::Int(match op {
        "+" => x.wrapping_add(y),
        "-" => x.wrapping_sub(y),
        "*" => x.wrapping_mul(y),
        // Floor division and a remainder with the divisor's sign, as Kaitai's Python target.
        "/" | "%" => {
            zero()?;
            let q = x.div_euclid(y) - i64::from(y < 0 && x.rem_euclid(y) != 0);
            if op == "/" { q } else { x.wrapping_sub(q.wrapping_mul(y)) }
        }
        "<<" => u32::try_from(y).ok().and_then(|s| x.checked_shl(s)).unwrap_or(0),
        ">>" => u32::try_from(y).ok().and_then(|s| x.checked_shr(s)).unwrap_or(if x < 0 { -1 } else { 0 }),
        "&" => x & y,
        "|" => x | y,
        "^" => x ^ y,
        _ => return Err(format!("operator {op} is not supported")),
    }))
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect::<Vec<_>>().join(" ")
}

fn fmt(v: &Val) -> String {
    match v {
        Val::Int(n) => n.to_string(),
        Val::Float(f) => {
            let s = format!("{f:.6}");
            let s = s.trim_end_matches('0').trim_end_matches('.');
            if s == "-0" { "0".into() } else { s.into() }
        }
        Val::Bool(b) => b.to_string(),
        Val::Str(s) => s.trim_end_matches(['\0', ' ']).to_string(),
        Val::Bytes(b) => hex(b),
        Val::Arr(a) => format!("[{}]", a.iter().map(fmt).collect::<Vec<_>>().join(", ")),
        Val::Obj(_) | Val::Io(..) => "…".into(),
        Val::Enum(_, name) => name.clone(),
    }
}

/// An expression written in YAML: text, or a bare number/boolean.
fn expr_of(y: &Yaml) -> Option<String> {
    match y {
        Yaml::String(s) | Yaml::Real(s) => Some(s.clone()),
        Yaml::Integer(n) => Some(n.to_string()),
        Yaml::Boolean(b) => Some(b.to_string()),
        _ => None,
    }
}

// Expressions.

#[derive(Debug)]
enum E {
    Lit(Val),
    Name(String),
    Enum(String, String),
    List(Vec<E>),
    Attr(Box<E>, String),
    Call(Box<E>, String, Vec<E>),
    Index(Box<E>, Box<E>),
    Un(&'static str, Box<E>),
    Bin(&'static str, Box<E>, Box<E>),
    Tern(Box<E>, Box<E>, Box<E>),
}

#[derive(Debug, Clone)]
enum Tok {
    Num(Val),
    Str(String),
    Id(String),
    Op(&'static str),
}

const OPS: [&str; 26] = ["<<", ">>", "<=", ">=", "==", "!=", "::", "+", "-", "*", "/", "%", "&", "|", "^", "<", ">", "?", ":", "(", ")", "[", "]", ".", ",", "~"];

fn tokens(src: &str) -> R<Vec<Tok>> {
    let c: Vec<char> = src.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < c.len() {
        let ch = c[i];
        if ch.is_whitespace() {
            i += 1;
        } else if ch.is_ascii_digit() {
            let st = i;
            while i < c.len() && (c[i].is_ascii_alphanumeric() || c[i] == '_' || (c[i] == '.' && c.get(i + 1).is_some_and(char::is_ascii_digit))) {
                i += 1;
            }
            let t: String = c[st..i].iter().filter(|&&x| x != '_').collect();
            let radix = |p: &str, r| t.strip_prefix(p).map(|d| i64::from_str_radix(d, r));
            let v = match radix("0x", 16).or(radix("0b", 2)).or(radix("0o", 8)) {
                Some(n) => Val::Int(n.map_err(|_| format!("bad number {t}"))?),
                None => match t.parse::<i64>() {
                    Ok(n) => Val::Int(n),
                    Err(_) => Val::Float(t.parse().map_err(|_| format!("bad number {t}"))?),
                },
            };
            out.push(Tok::Num(v));
        } else if ch == '\'' || ch == '"' {
            let mut s = String::new();
            i += 1;
            while i < c.len() && c[i] != ch {
                if ch == '"' && c[i] == '\\' && i + 1 < c.len() {
                    i += 1;
                    s.push(match c[i] {
                        'n' => '\n',
                        't' => '\t',
                        '0' => '\0',
                        x => x,
                    });
                } else {
                    s.push(c[i]);
                }
                i += 1;
            }
            if i >= c.len() {
                return Err("unclosed string".into());
            }
            i += 1;
            out.push(Tok::Str(s));
        } else if ch.is_alphabetic() || ch == '_' {
            let st = i;
            while i < c.len() && (c[i].is_alphanumeric() || c[i] == '_') {
                i += 1;
            }
            out.push(Tok::Id(c[st..i].iter().collect()));
        } else {
            let rest: String = c[i..c.len().min(i + 2)].iter().collect();
            let op = OPS.iter().find(|o| rest.starts_with(**o)).ok_or_else(|| format!("unexpected {ch}"))?;
            i += op.chars().count();
            out.push(Tok::Op(op));
        }
    }
    Ok(out)
}

fn parse_expr(src: &str) -> R<E> {
    let t = tokens(src)?;
    let mut p = Ex { t, i: 0, depth: 0 };
    let e = p.expr(0)?;
    if p.i < p.t.len() {
        return Err(format!("cannot read expression {src}"));
    }
    Ok(e)
}

struct Ex {
    t: Vec<Tok>,
    i: usize,
    depth: usize,
}

fn prec(t: &Tok) -> Option<(u8, &'static str)> {
    Some(match t {
        Tok::Id(k) if k == "or" => (2, "or"),
        Tok::Id(k) if k == "and" => (3, "and"),
        Tok::Op(o) => match *o {
            "==" | "!=" | "<" | "<=" | ">" | ">=" => (5, o),
            "|" => (6, o),
            "^" => (7, o),
            "&" => (8, o),
            "<<" | ">>" => (9, o),
            "+" | "-" => (10, o),
            "*" | "/" | "%" => (11, o),
            _ => return None,
        },
        _ => return None,
    })
}

impl Ex {
    fn peek(&self) -> Option<&Tok> {
        self.t.get(self.i)
    }

    fn eat(&mut self, op: &str) -> bool {
        let hit = matches!(self.peek(), Some(Tok::Op(o)) if *o == op);
        self.i += hit as usize;
        hit
    }

    fn want(&mut self, op: &str) -> R<()> {
        if self.eat(op) { Ok(()) } else { Err(format!("expected {op}")) }
    }

    fn expr(&mut self, min: u8) -> R<E> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err("expression nested too deep".into());
        }
        let mut lhs = self.unary()?;
        while let Some((p, op)) = self.peek().and_then(prec) {
            if p < min.max(1) {
                break;
            }
            self.i += 1;
            let rhs = self.expr(p + 1)?;
            lhs = E::Bin(op, Box::new(lhs), Box::new(rhs));
        }
        if min <= 1 && self.eat("?") {
            let a = self.expr(1)?;
            self.want(":")?;
            let b = self.expr(1)?;
            lhs = E::Tern(Box::new(lhs), Box::new(a), Box::new(b));
        }
        self.depth -= 1;
        Ok(lhs)
    }

    fn unary(&mut self) -> R<E> {
        if matches!(self.peek(), Some(Tok::Id(k)) if k == "not") {
            self.i += 1;
            return Ok(E::Un("not", Box::new(self.expr(5)?)));
        }
        for op in ["-", "~"] {
            if self.eat(op) {
                return Ok(E::Un(if op == "-" { "-" } else { "~" }, Box::new(self.unary()?)));
            }
        }
        let mut e = self.primary()?;
        loop {
            if self.eat(".") {
                let Some(Tok::Id(name)) = self.t.get(self.i).cloned() else { return Err("expected a name after .".into()) };
                self.i += 1;
                if self.eat("(") {
                    let args = self.list(")")?;
                    e = E::Call(Box::new(e), name, args);
                } else {
                    e = E::Attr(Box::new(e), name);
                }
            } else if self.eat("[") {
                let i = self.expr(0)?;
                self.want("]")?;
                e = E::Index(Box::new(e), Box::new(i));
            } else {
                return Ok(e);
            }
        }
    }

    fn list(&mut self, close: &str) -> R<Vec<E>> {
        let mut out = Vec::new();
        while !self.eat(close) {
            if !out.is_empty() {
                self.want(",")?;
            }
            out.push(self.expr(0)?);
        }
        Ok(out)
    }

    fn primary(&mut self) -> R<E> {
        let t = self.t.get(self.i).cloned().ok_or("expression ends too soon")?;
        self.i += 1;
        Ok(match t {
            Tok::Num(v) => E::Lit(v),
            Tok::Str(s) => E::Lit(Val::Str(s)),
            Tok::Id(k) if k == "true" || k == "false" => E::Lit(Val::Bool(k == "true")),
            Tok::Id(k) => {
                // `enum::member`, or `type::enum::member`: the last two parts.
                let mut parts = vec![k];
                while self.eat("::") {
                    match self.t.get(self.i).cloned() {
                        Some(Tok::Id(n)) => parts.push(n),
                        _ => return Err("expected a name after ::".into()),
                    }
                    self.i += 1;
                }
                match parts.len() {
                    1 => E::Name(parts.remove(0)),
                    n => E::Enum(parts[n - 2].clone(), parts[n - 1].clone()),
                }
            }
            Tok::Op("(") => {
                let e = self.expr(0)?;
                self.want(")")?;
                e
            }
            Tok::Op("[") => E::List(self.list("]")?),
            t => return Err(format!("unexpected {t:?}")),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A beacon layout in the SatNOGS style: AX.25 header with shifted callsigns, a switch on the
    /// frame type, bit fields, an enum and scaled values.
    const KSY: &str = r#"
meta:
  id: testsat
  endian: be
doc: |
  :field dest_callsign: ax25.dest.callsign_ror.callsign
  :field src_callsign: ax25.src.callsign_ror.callsign
  :field src_ssid: ax25.src_ssid.ssid
  :field battery_v: ax25.info.body.battery_v
  :field temperature_c: ax25.info.body.temperature_c
  :field mode: ax25.info.body.mode
  :field deployed: ax25.info.body.deployed
  :field uptime_s: ax25.info.body.uptime_s
  :field message: ax25.info.body.text
seq:
  - id: ax25
    type: frame
types:
  frame:
    seq:
      - id: dest
        type: callsign_raw
      - id: dest_ssid
        type: ssid_mask
      - id: src
        type: callsign_raw
      - id: src_ssid
        type: ssid_mask
      - id: ctl
        type: u1
      - id: pid
        type: u1
      - id: info
        type: info
        size-eos: true
  callsign_raw:
    seq:
      - id: callsign_ror
        process: ror(1)
        size: 6
        type: callsign
  callsign:
    seq:
      - id: callsign
        type: str
        encoding: ASCII
        size: 6
        valid:
          any-of:
            - '"TEST  "'
            - '"N0CALL"'
            - '"CQ    "'
  ssid_mask:
    seq:
      - id: ssid_mask
        type: u1
    instances:
      ssid:
        value: (ssid_mask & 0x0f) >> 1
  info:
    seq:
      - id: kind
        type: u1
      - id: body
        type:
          switch-on: kind
          cases:
            0x01: telemetry
            0x3A: message
  telemetry:
    seq:
      - id: battery_raw
        type: u2
      - id: temperature_raw
        type: s2le
      - id: mode
        type: b3
        enum: modes
      - id: deployed
        type: b1
      - id: spare
        type: b4
      - id: uptime_raw
        type: u1
        repeat: expr
        repeat-expr: 3
    instances:
      battery_v:
        value: battery_raw * 0.001
      temperature_c:
        value: 'temperature_raw / 100.0'
      uptime_s:
        value: '(uptime_raw[0] << 16) | (uptime_raw[1] << 8) | uptime_raw[2]'
  message:
    seq:
      - id: text
        type: str
        encoding: UTF-8
        size-eos: true
enums:
  modes:
    0: safe
    2: nominal
"#;

    fn call(s: &str, ssid: u8) -> Vec<u8> {
        let mut b: Vec<u8> = format!("{s:<6}").bytes().map(|c| c << 1).collect();
        b.push(0x60 | (ssid << 1));
        b
    }

    fn frame(info: &[u8]) -> Vec<u8> {
        let mut f = call("CQ", 0);
        f.extend(call("TEST", 7));
        f.extend([0x03, 0xF0]);
        f.extend(info);
        f
    }

    fn get<'a>(d: &'a Decoded, k: &str) -> Option<&'a str> {
        d.values.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str())
    }

    #[test]
    fn decodes_a_telemetry_beacon() {
        let l = Layout::parse(KSY).unwrap();
        // battery 7400 mV, -12.5 °C (little-endian), mode 2 + deployed, uptime 0x010203.
        let t = -1250i16;
        let f = frame(&[0x01, 0x1C, 0xE8, t.to_le_bytes()[0], t.to_le_bytes()[1], 0b0101_0000, 1, 2, 3]);
        let d = l.decode(&f);
        assert_eq!(d.error, None);
        assert_eq!(get(&d, "dest_callsign"), Some("CQ"));
        assert_eq!(get(&d, "src_callsign"), Some("TEST"));
        assert_eq!(get(&d, "src_ssid"), Some("7"));
        assert_eq!(get(&d, "battery_v"), Some("7.4"));
        assert_eq!(get(&d, "temperature_c"), Some("-12.5"));
        assert_eq!(get(&d, "mode"), Some("nominal"));
        assert_eq!(get(&d, "deployed"), Some("true"));
        assert_eq!(get(&d, "uptime_s"), Some("66051"));
        assert_eq!(get(&d, "message"), None);
        // The other case of the switch: a text message.
        let d = l.decode(&frame(b":hello"));
        assert_eq!((get(&d, "message"), get(&d, "battery_v"), d.error.as_deref()), (Some("hello"), None, None));
    }

    #[test]
    fn bad_frames_and_layouts_give_errors() {
        let l = Layout::parse(KSY).unwrap();
        // Cut short: the header values stay, the error says what was missing.
        let d = l.decode(&frame(&[0x01, 0x1C])[..18]);
        assert_eq!(get(&d, "src_callsign"), Some("TEST"));
        assert!(d.error.as_deref().is_some_and(|e| e.contains("too short")), "{:?}", d.error);
        // Another satellite's callsign fails `valid`.
        let mut f = call("CQ", 0);
        f.extend(call("OTHER", 0));
        assert!(l.decode(&f).error.is_some_and(|e| e.contains("not valid")));
        // A switch value with no case: no body, as Kaitai does.
        let d = l.decode(&frame(&[0x7F, 1, 2]));
        assert_eq!((d.error.as_deref(), get(&d, "battery_v"), get(&d, "src_callsign")), (None, None, Some("TEST")));
        assert!(l.decode(&[]).error.is_some());
        // Broken layouts.
        assert!(Layout::parse("not: [valid").is_err());
        assert!(Layout::parse("meta: {id: x}").is_err());
        let odd = "seq:\n  - id: a\n    type: u3\n  - id: b\n    type: u1\n    if: a +* 2\n  - id: c\n    type: x(1)\n";
        let d = Layout::parse(odd).unwrap().decode(&[1, 2, 3]);
        assert!(d.error.is_some_and(|e| e.contains("not supported")));
        // A layout that refers to itself stops instead of overflowing the stack.
        let deep = "seq:\n  - id: a\n    type: t\ntypes:\n  t:\n    seq:\n      - id: a\n        type: t\n";
        assert!(Layout::parse(deep).unwrap().decode(&[0; 4]).error.is_some());
        let loopy = "seq:\n  - id: a\n    type: u1\ninstances:\n  x:\n    value: x + 1\n";
        let d = Layout::parse(loopy).unwrap().decode(&[1]);
        assert_eq!(get(&d, "a"), Some("1"));
        assert_eq!(get(&d, "x"), None);
    }

    #[test]
    fn expressions() {
        let l = Layout::parse("seq:\n  - id: a\n    type: u1\n").unwrap();
        let p = P { l: &l, root: RefCell::new(Weak::new()), err: RefCell::new(None), depth: Cell::new(0) };
        let root = p.parse_type("", &mut Stream { d: vec![7], pos: 0, bits: 0, nbits: 0 }, Weak::new(), false);
        let ev = |s: &str| fmt(&p.eval(&parse_expr(s).unwrap(), &root, None).unwrap());
        assert_eq!(ev("1 + 2 * 3 - -1"), "8");
        assert_eq!(ev("-7 / 2"), "-4");
        assert_eq!(ev("a > 5 and not a == 8 ? 'yes' : 'no'"), "yes");
        assert_eq!(ev("(a << 4 | 0x0F) & 0b1111_0000"), "112");
        assert_eq!(ev("'12'.to_i + [1, 2, 3].length + 'ff'.to_i(16)"), "270");
        assert_eq!(ev("_io.size"), "1");
        assert_eq!(ev("a * 0.5"), "3.5");
    }

    /// A real layout and frame: `RUSTSDR_KSY=path RUSTSDR_KSY_HEX="aa bb …" cargo test -p
    /// sdr-ch-cubesat real_satnogs_layout -- --ignored --nocapture` (a .ksy from the SatNOGS
    /// decoders repository and a frame's hex from a SatNOGS observation).
    #[test]
    #[ignore]
    fn real_satnogs_layout() {
        let text = std::fs::read_to_string(std::env::var("RUSTSDR_KSY").expect("RUSTSDR_KSY")).unwrap();
        let hex = std::env::var("RUSTSDR_KSY_HEX").expect("RUSTSDR_KSY_HEX");
        let bytes: Vec<u8> = hex.split_whitespace().flat_map(|w| w.as_bytes().chunks(2).map(|c| u8::from_str_radix(std::str::from_utf8(c).unwrap(), 16).unwrap()).collect::<Vec<_>>()).collect();
        let d = Layout::parse(&text).unwrap().decode(&bytes);
        for (k, v) in &d.values {
            println!("{k}: {v}");
        }
        println!("error: {:?}", d.error);
        assert!(!d.values.is_empty());
    }
}
