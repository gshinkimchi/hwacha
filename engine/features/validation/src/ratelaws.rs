//! Rate-law checker, a port of `server/features/val_ratelaws.py` (itself a port of Iridium's ModelCheckerLib).
//! * The laws are data: `ratelaws/*.json` in this crate (the 18 built-ins), then `<data dir>/ratelaws/*.json`
//!   (user layer, overrides by id). Every entry is validated on load; one that fails its own invariants (R015)
//!   does not take part.
//! * Structural pass: canonicalise writing (not algebra: like terms in a sum are NOT collected, products are NOT
//!   distributed over sums), bind roles by shape first and names last, then classify the tree diff (S003..S017).
//! * Behavioural pass (opt-in): sample the bound rate law over a grid and test the law's declared invariants
//!   (D001..D007), compare it numerically with the law (D006/D008), and evaluate every rate at t0 (D101).
//!   Every D finding carries a witness: the exact values where the claim broke.
//! * The report lists the passes that ran and the laws applied, and is "inconclusive" when no reaction matched.
//!
//! Expressions are parsed here with Python's grammar (binary, left-nested `+ - * /`, right-associative `^`
//! binding tighter than unary minus) so the raw trees, and so the findings, match the old checker.
use crate::common::{data_dir, g};
use hwacha_engine::{Ctx, Error, RoadRunner};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Instant;

pub const TOOL: crate::Tool = crate::Tool {
    id: "ratelaws", name: "Check rate laws",
    question: "Is each reaction's kinetic law a correctly written instance of a known rate law?",
    inputs: &["model"], status: "port", ported: true,
    help: &[
        "Port of the Sauro lab ModelCheckerLib rate-law checker (Delphi), with its 18 built-in laws as JSON, plus user laws in <app data folder>/ratelaws.",
        "Per reaction: no kinetic law (S015), unreadable law (S016), undefined symbol (S014), reactant the rate ignores (S017).",
        "Matches the rate law to a registered law by shape (S001 no match, S002 ambiguous, S013 '# @ratelaw <id>' annotation not usable).",
        "Against the matched law: wrong operator (S003), duplicated operand (S004), missing term (S005), extra term (S006), wrong or transposed symbol (S007), wrong exponent (S008), regrouped (S010), unconventional name (S011), wrong number (S012).",
        "The app runs the structural pass only. The behavioural pass (D001-D008, D101) is in the engine but the app does not turn it on.",
    ],
};

const FLOOR: f64 = 0.55;
const MARGIN: f64 = 0.05;
const AMBIGUITY_CEILING: f64 = 0.25; // RateLaw.Associate.pas
const MAX_BINDINGS: usize = 20000; // ponytail: brute-force binder; prune if laws get wide
const GRID_CAP: usize = 300; // sampled parameter combinations per invariant
const BUILTIN: [&str; 9] = ["time", "pi", "exponentiale", "avogadro", "inf", "INF", "NaN", "true", "false"];
const INVARIANT_TYPES: [&str; 10] = ["zero_at", "value_at", "zero_at_any_zero", "nonnegative", "monotonic", "limit",
                                     "bounded_above", "sigmoidal", "symmetric", "homogeneous"];
const INHIBITOR_SBO: [&str; 1] = ["SBO:0000020"];
const ACTIVATOR_SBO: [&str; 4] = ["SBO:0000459", "SBO:0000461", "SBO:0000013", "SBO:0000021"];

macro_rules! builtins { ($($f:literal),*) => { &[$(($f, include_str!(concat!("../ratelaws/", $f)))),*] } }
const BUILTIN_LAWS: &[(&str, &str)] = builtins!(
    "catalytic_mass_action.json", "competitive_inhibition.json", "convenience_uni_uni.json", "hill_activation.json",
    "hill_activation_lumped.json", "hill_repression.json", "hill_repression_const.json", "hill_repression_lumped.json",
    "mass_action_irrev.json", "mass_action_rev.json", "michaelis_menten_irrev.json", "modifier_proportional.json",
    "noncompetitive_inhibition.json", "ordered_bi_bi.json", "reversible_mm.json", "reversible_mm_keq.json",
    "uncompetitive_inhibition.json", "zero_order.json");

fn fmt(v: f64) -> String { g(v, 6) }
fn builtin(s: &str) -> bool { BUILTIN.contains(&s) }
/// Python's str() of a JSON scalar.
fn jstr(v: &Value) -> String { v.as_str().map_or_else(|| v.to_string(), String::from) }

// ---------------------------------------------------------------- expression trees
// N(value) | Id(name) | Op(kind, children) with kind in add mul pow (canonical and raw), sub div neg (raw only),
// "fn:<name>".

#[derive(Clone, Debug, PartialEq)]
pub enum T { N(f64), Id(String), Op(String, Vec<T>) }

fn op(k: &str, c: Vec<T>) -> T { T::Op(k.into(), c) }
fn kind(t: &T) -> &str { match t { T::N(_) => "n", T::Id(_) => "id", T::Op(k, _) => k } }
fn kids(t: &T) -> &[T] { match t { T::Op(_, c) => c, _ => &[] } }
fn is_n(t: &T, v: f64) -> bool { matches!(t, T::N(x) if *x == v) }
const N1: T = T::N(1.0);
const N0: T = T::N(0.0);

/// Antimony infix -> raw tree, with Python's precedence (the old checker used `ast`).
pub fn parse(text: &str) -> Result<T, String> {
    let s: Vec<char> = text.chars().collect();
    let mut toks: Vec<(char, String)> = vec![]; // ('n', num) | ('i', id) | (sym, "")
    let mut i = 0;
    while i < s.len() {
        let c = s[i];
        if c.is_whitespace() { i += 1; continue; }
        if c.is_ascii_digit() || (c == '.' && s.get(i + 1).is_some_and(|d| d.is_ascii_digit())) {
            let st = i;
            while i < s.len() && (s[i].is_ascii_digit() || s[i] == '.') { i += 1; }
            if i < s.len() && (s[i] == 'e' || s[i] == 'E') {
                let mut j = i + 1;
                if j < s.len() && (s[j] == '+' || s[j] == '-') { j += 1; }
                if j < s.len() && s[j].is_ascii_digit() {
                    i = j;
                    while i < s.len() && s[i].is_ascii_digit() { i += 1; }
                }
            }
            toks.push(('n', s[st..i].iter().collect()));
        } else if c.is_alphabetic() || c == '_' {
            let st = i;
            while i < s.len() && (s[i].is_alphanumeric() || s[i] == '_') { i += 1; }
            toks.push(('i', s[st..i].iter().collect()));
        } else if c == '*' && s.get(i + 1) == Some(&'*') {
            toks.push(('^', String::new()));
            i += 2;
        } else if "+-*/^(),".contains(c) {
            toks.push((c, String::new()));
            i += 1;
        } else {
            return Err(format!("unsupported character '{c}'"));
        }
    }
    struct P { t: Vec<(char, String)>, i: usize }
    impl P {
        fn peek(&self) -> Option<char> { self.t.get(self.i).map(|t| t.0) }
        fn eat(&mut self, c: char) -> bool { let m = self.peek() == Some(c); if m { self.i += 1; } m }
        fn expr(&mut self) -> Result<T, String> {
            let mut a = self.term()?;
            loop {
                if self.eat('+') { a = op("add", vec![a, self.term()?]); }
                else if self.eat('-') { a = op("sub", vec![a, self.term()?]); }
                else { return Ok(a); }
            }
        }
        fn term(&mut self) -> Result<T, String> {
            let mut a = self.factor()?;
            loop {
                if self.eat('*') { a = op("mul", vec![a, self.factor()?]); }
                else if self.eat('/') { a = op("div", vec![a, self.factor()?]); }
                else { return Ok(a); }
            }
        }
        fn factor(&mut self) -> Result<T, String> {
            if self.eat('-') { return Ok(op("neg", vec![self.factor()?])); }
            if self.eat('+') { return self.factor(); }
            let a = self.primary()?;
            if self.eat('^') { return Ok(op("pow", vec![a, self.factor()?])); }
            Ok(a)
        }
        fn primary(&mut self) -> Result<T, String> {
            let (c, v) = self.t.get(self.i).cloned().ok_or("unexpected end of expression")?;
            self.i += 1;
            match c {
                'n' => v.parse::<f64>().map(T::N).map_err(|_| format!("bad number {v}")),
                'i' if self.eat('(') => {
                    let mut a = vec![];
                    if !self.eat(')') {
                        loop {
                            a.push(self.expr()?);
                            if self.eat(')') { break; }
                            if !self.eat(',') { return Err("expected ',' or ')'".into()); }
                        }
                    }
                    Ok(op(&format!("fn:{v}"), a))
                }
                'i' => Ok(T::Id(v)),
                '(' => { let a = self.expr()?; if self.eat(')') { Ok(a) } else { Err("expected ')'".into()) } }
                c => Err(format!("unexpected '{c}'")),
            }
        }
    }
    let mut p = P { t: toks, i: 0 };
    let r = p.expr()?;
    if p.i != p.t.len() { return Err("invalid syntax".into()); }
    Ok(r)
}

/// Canonical signature: a total order independent of hashing.
fn sig(t: &T) -> String {
    match t {
        T::N(v) => g(*v, 12),
        T::Id(s) => s.clone(),
        T::Op(k, c) => format!("{k}({})", c.iter().map(sig).collect::<Vec<_>>().join(",")),
    }
}
fn size(t: &T) -> usize { 1 + kids(t).iter().map(size).sum::<usize>() }
fn idents(t: &T) -> Vec<String> {
    fn go(t: &T, out: &mut Vec<String>) { if let T::Id(s) = t { out.push(s.clone()) } kids(t).iter().for_each(|c| go(c, out)) }
    let mut v = vec![];
    go(t, &mut v);
    v
}
fn rename(t: &T, m: &HashMap<String, String>) -> T {
    match t {
        T::Id(s) => T::Id(m.get(s).cloned().unwrap_or_else(|| s.clone())),
        T::N(_) => t.clone(),
        T::Op(k, c) => T::Op(k.clone(), c.iter().map(|x| rename(x, m)).collect()),
    }
}

/// The model's function definitions: id -> (arguments, body).
type Functions = HashMap<String, (Vec<String>, T)>;
/// `t` with every call of a model function replaced by its body.
fn inline(t: &T, funcs: &Functions) -> T {
    let T::Op(k, c) = t else { return t.clone() };
    let c: Vec<T> = c.iter().map(|x| inline(x, funcs)).collect();
    match k.strip_prefix("fn:").and_then(|f| funcs.get(f)) {
        Some((args, body)) if args.len() == c.len() => bound(&inline(body, funcs), &args.iter().map(String::as_str).zip(&c).collect()),
        _ => T::Op(k.clone(), c),
    }
}
fn bound(t: &T, args: &HashMap<&str, &T>) -> T {
    match t {
        T::Id(s) => args.get(s.as_str()).map_or_else(|| t.clone(), |x| (*x).clone()),
        T::N(_) => t.clone(),
        T::Op(k, c) => T::Op(k.clone(), c.iter().map(|x| bound(x, args)).collect()),
    }
}

pub fn canon(t: &T) -> T {
    let T::Op(k, c) = t else { return t.clone() };
    match k.as_str() {
        "neg" => canon(&op("mul", vec![T::N(-1.0), c[0].clone()])),
        "sub" => canon(&op("add", vec![c[0].clone(), op("mul", vec![T::N(-1.0), c[1].clone()])])),
        "div" => canon(&op("mul", vec![c[0].clone(), op("pow", vec![c[1].clone(), T::N(-1.0)])])),
        "pow" | "fn:pow" if c.len() == 2 => cpow(canon(&c[0]), canon(&c[1])),
        "add" => cadd(c.iter().map(canon).collect()),
        "mul" => cmul(c.iter().map(canon).collect()),
        _ => T::Op(k.clone(), c.iter().map(canon).collect()),
    }
}

fn cpow(b: T, e: T) -> T {
    if e == N1 { return b; }
    if e == N0 || b == N1 { return N1; }
    if let (T::N(x), T::N(y)) = (&b, &e) {
        if *x > 0.0 || y.fract() == 0.0 {
            let v = x.powf(*y);
            if !(*x == 0.0 && *y < 0.0) && v.is_finite() { return T::N(v); }
        }
    }
    match b {
        T::Op(k, c) if k == "pow" => { let [x, a] = <[T; 2]>::try_from(c).unwrap(); cpow(x, cmul(vec![a, e])) } // (x^a)^b = x^(a*b)
        T::Op(k, c) if k == "mul" => cmul(c.into_iter().map(|f| cpow(f, e.clone())).collect()), // not over a sum
        b => op("pow", vec![b, e]),
    }
}

fn sorted(mut v: Vec<T>) -> Vec<T> {
    let mut keyed: Vec<(String, T)> = v.drain(..).map(|x| (sig(&x), x)).collect();
    keyed.sort_by(|a, b| a.0.cmp(&b.0));
    keyed.into_iter().map(|x| x.1).collect()
}

fn cadd(items: Vec<T>) -> T {
    let flat: Vec<T> = items.into_iter().flat_map(|x| match x { T::Op(k, c) if k == "add" => c, x => vec![x] }).collect();
    let total = flat.iter().filter_map(|x| if let T::N(v) = x { Some(*v) } else { None }).fold(0.0, |a, b| a + b);
    let mut rest: Vec<T> = flat.into_iter().filter(|x| !matches!(x, T::N(_))).collect(); // Km + Km stays visible
    if total != 0.0 || rest.is_empty() { rest.push(T::N(total)); }
    if rest.len() == 1 { rest.pop().unwrap() } else { op("add", sorted(rest)) }
}

fn cmul(items: Vec<T>) -> T {
    let flat: Vec<T> = items.into_iter().flat_map(|x| match x { T::Op(k, c) if k == "mul" => c, x => vec![x] }).collect();
    let mut coef = 1.0;
    let mut groups: Vec<(String, T, Vec<T>)> = vec![];
    for x in flat {
        let (base, exp) = match x {
            T::N(v) => { coef *= v; continue; }
            T::Op(k, c) if k == "pow" => { let [b, e] = <[T; 2]>::try_from(c).unwrap(); (b, e) }
            x => (x, N1),
        };
        let s = sig(&base);
        match groups.iter_mut().find(|g| g.0 == s) { Some(g) => g.2.push(exp), None => groups.push((s, base, vec![exp])) }
    }
    if coef == 0.0 { return N0; }
    let mut factors = vec![];
    for (_, base, mut exps) in groups {
        let e = if exps.len() == 1 { exps.pop().unwrap() } else { cadd(exps) };
        match cpow(base, e) {
            T::N(v) => coef *= v,
            T::Op(k, c) if k == "mul" => factors.extend(c),
            f => factors.push(f),
        }
    }
    if coef != 1.0 || factors.is_empty() { factors.push(T::N(coef)); }
    if factors.len() == 1 { factors.pop().unwrap() } else { op("mul", sorted(factors)) }
}

/// Readable printer for raw and canonical trees.
pub fn infix(t: &T) -> String { infix_p(t, 0) }
fn infix_p(t: &T, prec: u8) -> String {
    let neg_exp = |f: &T| matches!(f, T::Op(k, c) if k == "pow" && matches!(c[1], T::N(v) if v < 0.0));
    let (out, p) = match t {
        T::N(v) => (fmt(*v), if *v < 0.0 { 2 } else { 4 }),
        T::Id(s) => (s.clone(), 4),
        T::Op(k, c) => match k.as_str() {
            "add" | "sub" => {
                let mut parts = vec![infix_p(&c[0], 1)];
                for x in &c[1..] {
                    parts.push(if k == "sub" { format!("- {}", infix_p(x, 2)) } else {
                        match x {
                            T::Op(m, f) if m == "mul" && is_n(&f[0], -1.0) => format!("- {}", infix_p(&cmul(f[1..].to_vec()), 2)),
                            T::N(v) if *v < 0.0 => format!("- {}", fmt(-v)),
                            x => format!("+ {}", infix_p(x, 1)),
                        }
                    });
                }
                (parts.join(" "), 1)
            }
            "mul" => {
                let num: Vec<&T> = c.iter().filter(|f| !neg_exp(f)).collect();
                let den: Vec<T> = c.iter().filter(|f| neg_exp(f)).map(|f| {
                    let k = kids(f);
                    let T::N(e) = k[1] else { unreachable!() };
                    cpow(k[0].clone(), T::N(-e))
                }).collect();
                let mut s = if num.first().is_some_and(|f| is_n(f, -1.0)) {
                    let r = num[1..].iter().map(|f| infix_p(f, 3)).collect::<Vec<_>>().join("*");
                    format!("-{}", if r.is_empty() { "1".into() } else { r })
                } else {
                    let r = num.iter().map(|f| infix_p(f, 2)).collect::<Vec<_>>().join("*");
                    if r.is_empty() { "1".into() } else { r }
                };
                if !den.is_empty() {
                    s += "/";
                    s += &if den.len() == 1 { infix_p(&den[0], 3) } else {
                        format!("({})", den.iter().map(|f| infix_p(f, 2)).collect::<Vec<_>>().join("*"))
                    };
                }
                (s, 2)
            }
            "div" => (format!("{}/{}", infix_p(&c[0], 2), infix_p(&c[1], 3)), 2),
            "neg" => (format!("-{}", infix_p(&c[0], 3)), 2),
            "pow" => (format!("{}^{}", infix_p(&c[0], 4), infix_p(&c[1], 4)), 3),
            _ => (format!("{}({})", &k[3..], c.iter().map(infix).collect::<Vec<_>>().join(", ")), 4),
        },
    };
    if p < prec { format!("({out})") } else { out }
}

// ---------------------------------------------------------------- diff and cost (RateLaw.Diff.pas)

fn comm(t: &T) -> bool { matches!(kind(t), "add" | "mul") }

fn unmatched<'a>(a: &'a [T], b: &'a [T]) -> (Vec<&'a T>, Vec<&'a T>) {
    let mut left_b: Vec<&T> = b.iter().collect();
    let mut left_a = vec![];
    for x in a {
        let s = sig(x);
        match left_b.iter().position(|y| sig(y) == s) { Some(j) => { left_b.remove(j); } None => left_a.push(x) }
    }
    (left_a, left_b)
}

struct D { kind: &'static str, model: Option<T>, expect: Option<T>, mparent: Option<T>, eparent: Option<T> }

fn diff_trees(m: &T, e: &T, mp: Option<&T>, ep: Option<&T>, in_exp: bool, out: &mut Vec<D>) {
    if sig(m) == sig(e) { return; }
    let mut d = |k: &'static str, a: Option<&T>, b: Option<&T>, pa: Option<&T>, pb: Option<&T>| out.push(D {
        kind: k, model: a.cloned(), expect: b.cloned(), mparent: pa.cloned(), eparent: pb.cloned() });
    if kind(m) != kind(e) {
        // x against x^a (or the reverse) is a missing or extra power, not a different operator.
        let bare = (kind(m) == "pow" && sig(&kids(m)[0]) == sig(e)) || (kind(e) == "pow" && sig(&kids(e)[0]) == sig(m));
        d(if in_exp || bare { "exponent" } else { "operator" }, Some(m), Some(e), mp, ep);
    } else if in_exp && matches!(m, T::Id(_) | T::N(_)) {
        d("exponent", Some(m), Some(e), mp, ep);
    } else if let T::Id(_) = m {
        d("ident", Some(m), Some(e), mp, ep);
    } else if let T::N(_) = m {
        d("literal", Some(m), Some(e), mp, ep);
    } else if kind(m) == "pow" {
        diff_trees(&kids(m)[0], &kids(e)[0], Some(m), Some(e), in_exp, out);
        diff_trees(&kids(m)[1], &kids(e)[1], Some(m), Some(e), true, out);
    } else if comm(m) {
        let (ma, eb) = unmatched(kids(m), kids(e));
        if ma.len() == 1 && eb.len() == 1 {
            let s = sig(ma[0]);
            if kids(m).iter().filter(|c| sig(c) == s).count() > 1 {
                d("duplicate", Some(ma[0]), Some(eb[0]), Some(m), Some(e));
            } else {
                diff_trees(ma[0], eb[0], Some(m), Some(e), in_exp, out);
            }
        } else {
            for x in ma { d("extra", Some(x), None, Some(m), Some(e)); }
            for x in eb { d("missing", None, Some(x), Some(m), Some(e)); }
        }
    } else if kids(m).len() != kids(e).len() {
        d("arity", Some(m), Some(e), mp, ep);
    } else {
        for (a, b) in kids(m).iter().zip(kids(e)) { diff_trees(a, b, Some(m), Some(e), in_exp, out); }
    }
}

fn align_cost(a: &T, b: &T) -> usize {
    let (mut ma, mut eb) = unmatched(kids(a), kids(b));
    let mut cost = 0;
    while !ma.is_empty() && !eb.is_empty() {
        let costs: Vec<usize> = eb.iter().map(|y| subtree_cost(ma[0], y)).collect();
        let j = (0..costs.len()).min_by_key(|&j| costs[j]).unwrap(); // first minimum, as np.argmin
        cost += costs[j];
        ma.remove(0);
        eb.remove(j);
    }
    cost + ma.iter().map(|x| size(x)).sum::<usize>() + eb.iter().map(|x| size(x)).sum::<usize>()
}

fn subtree_cost(a: &T, b: &T) -> usize {
    if sig(a) == sig(b) { return 0; }
    if kind(a) != kind(b) {
        if kids(a).is_empty() || kids(b).is_empty() { return size(a).max(size(b)); }
        return 1 + align_cost(a, b);
    }
    if kids(a).is_empty() { return 1; }
    if comm(a) { return align_cost(a, b); }
    if kids(a).len() != kids(b).len() { return 1 + align_cost(a, b); }
    kids(a).iter().zip(kids(b)).map(|(x, y)| subtree_cost(x, y)).sum()
}

fn diff_cost(m: &T, e: &T) -> f64 {
    if sig(m) == sig(e) { return 0.0; }
    (2.0 * subtree_cost(m, e) as f64 / (size(m) + size(e)) as f64).min(1.0)
}

fn same_child_multiset(a: Option<&T>, b: Option<&T>) -> bool {
    let (Some(a), Some(b)) = (a, b) else { return false };
    let ms = |t: &T| { let mut v: Vec<String> = kids(t).iter().map(sig).collect(); v.sort(); v };
    !kids(a).is_empty() && ms(a) == ms(b)
}

// ---------------------------------------------------------------- numeric evaluation (total on maths; Err = cannot evaluate)

fn eval(t: &T, env: &dyn Fn(&str) -> Option<f64>) -> Result<f64, String> {
    let T::Op(k, c) = t else {
        return match t {
            T::N(v) => Ok(*v),
            T::Id(s) => env(s).or(match s.as_str() { "pi" => Some(std::f64::consts::PI), "exponentiale" => Some(std::f64::consts::E), _ => None })
                .ok_or_else(|| format!("no value for \"{s}\"")),
            _ => unreachable!(),
        };
    };
    let a = c.iter().map(|x| eval(x, env)).collect::<Result<Vec<f64>, String>>()?;
    let nan_min = |x: f64, y: f64| if x.is_nan() || y.is_nan() { f64::NAN } else { x.min(y) };
    let nan_max = |x: f64, y: f64| if x.is_nan() || y.is_nan() { f64::NAN } else { x.max(y) };
    Ok(match (k.as_str(), a.len()) {
        ("add", _) => a[1..].iter().fold(a[0], |s, x| s + x),
        ("mul", _) => a[1..].iter().fold(a[0], |s, x| s * x),
        ("sub", _) => a[0] - a[1],
        ("div", _) => a[0] / a[1],
        ("neg", _) => -a[0],
        ("pow" | "fn:pow", 2) => a[0].powf(a[1]),
        ("fn:min", n) if n > 0 => a[1..].iter().fold(a[0], |s, &x| nan_min(s, x)),
        ("fn:max", n) if n > 0 => a[1..].iter().fold(a[0], |s, &x| nan_max(s, x)),
        ("fn:log", 2) => a[1].ln() / a[0].ln(), // SBML log(base, x)
        ("fn:exp", 1) => a[0].exp(),
        ("fn:ln" | "fn:log", 1) => a[0].ln(),
        ("fn:log10", 1) => a[0].log10(),
        ("fn:sqrt", 1) => a[0].sqrt(),
        ("fn:abs", 1) => a[0].abs(),
        ("fn:sin", 1) => a[0].sin(),
        ("fn:cos", 1) => a[0].cos(),
        ("fn:tan", 1) => a[0].tan(),
        ("fn:floor", 1) => a[0].floor(),
        ("fn:ceil", 1) => a[0].ceil(),
        _ => return Err(format!("{}() is not evaluated by the checker", k.get(3..).unwrap_or(k))),
    })
}

// ---------------------------------------------------------------- sampling grids

/// A K x M grid of cells: K sampled combinations of the non-swept roles, M values of the swept one (1 if none).
/// `vars` hold one value per cell, row-major; later entries shadow earlier ones and the model's `base` values.
struct Grid<'a> { k: usize, m: usize, vars: Vec<(String, Vec<f64>)>, base: &'a HashMap<String, f64> }

impl Grid<'_> {
    fn get(&self, cell: usize, name: &str) -> Option<f64> {
        self.vars.iter().rev().find(|v| v.0 == name).map(|v| v.1[cell]).or_else(|| self.base.get(name).copied())
    }
    fn n(&self) -> usize { self.k * self.m }
    fn eval_all(&self, t: &T) -> Result<Vec<f64>, String> {
        (0..self.n()).map(|c| eval(t, &|s| self.get(c, s))).collect()
    }
    fn witness(&self, cell: usize, names: &[String]) -> Map<String, Value> {
        names.iter().filter_map(|r| self.vars.iter().rev().find(|v| &v.0 == r).map(|v| (r.clone(), json!(v.1[cell])))).collect()
    }
}

/// ponytail: deterministic SplitMix64 stands in for numpy's PCG64, so grids over GRID_CAP combinations draw
/// different (equally valid) samples than the old Python; grids up to GRID_CAP are the full product and match.
struct Rng(u64);
impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9E3779B97F4A7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58476D1CE4E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D049BB133111EB);
        ((z ^ (z >> 31)) % n as u64) as usize
    }
}

type Roles = Vec<(String, Value)>;
fn role<'a>(roles: &'a Roles, name: &str) -> Option<&'a Value> { roles.iter().find(|r| r.0 == name).map(|r| &r.1) }

fn role_values(spec: &Value, roles: &Roles, r: &str, sweep: bool) -> Vec<f64> {
    let sp = &spec["sampling"][r];
    let is_species = role(roles, r).map_or(true, |i| i["kind"] == "species");
    let f = |v: &Value| v.as_f64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok())).unwrap_or(f64::NAN);
    let (lo, hi, n, log) = if sp.is_object() {
        (f(&sp["range"][0]), f(&sp["range"][1]), sp["n"].as_f64().map_or(8, |n| n as usize), sp["scale"].as_str().unwrap_or("log") == "log")
    } else if is_species { (1e-3, 1e3, 64, true) } else { (1e-2, 1e2, 4, true) };
    let n = if sweep { n.max(2) } else { n.min(6) };
    let (a, b) = if log { (lo.log10(), hi.log10()) } else { (lo, hi) };
    let step = if n > 1 { (b - a) / (n - 1) as f64 } else { 0.0 };
    let mut v: Vec<f64> = (0..n).map(|i| if i == n - 1 && n > 1 { b } else { i as f64 * step + a }).collect(); // np.linspace
    if log { v.iter_mut().for_each(|x| *x = 10f64.powf(*x)); }
    if role(roles, r).is_some_and(|i| i["integer"] == true) {
        v.iter_mut().for_each(|x| *x = x.round_ties_even());
        v.sort_by(f64::total_cmp);
        v.dedup();
    }
    v
}

fn grid<'a>(spec: &Value, roles: &Roles, names: &[String], rng: &mut Rng, sweep: Option<&str>, base: &'a HashMap<String, f64>) -> Grid<'a> {
    let others: Vec<&String> = names.iter().filter(|r| Some(r.as_str()) != sweep).collect();
    let vals: Vec<Vec<f64>> = others.iter().map(|r| role_values(spec, roles, r, false)).collect();
    let total: usize = vals.iter().map(Vec::len).product();
    let cols: Vec<Vec<f64>> = if total <= GRID_CAP {
        // itertools.product order: the last role varies fastest
        vals.iter().enumerate().map(|(i, v)| {
            let inner: usize = vals[i + 1..].iter().map(Vec::len).product();
            (0..total).map(|row| v[(row / inner) % v.len()]).collect()
        }).collect()
    } else {
        vals.iter().map(|v| (0..GRID_CAP).map(|_| v[rng.below(v.len())]).collect()).collect()
    };
    let k = cols.first().map_or(1, Vec::len);
    let sw = sweep.map(|s| role_values(spec, roles, s, true));
    let m = sw.as_ref().map_or(1, Vec::len);
    let mut vars: Vec<(String, Vec<f64>)> = others.iter().zip(&cols)
        .map(|(r, c)| ((*r).clone(), (0..k * m).map(|cell| c[cell / m]).collect())).collect();
    if let (Some(s), Some(w)) = (sweep, sw) { vars.push((s.to_string(), (0..k * m).map(|cell| w[cell % m]).collect())); }
    Grid { k, m, vars, base }
}

// ---------------------------------------------------------------- invariants

fn vars_of(inv: &Value, family: &HashMap<String, Vec<String>>) -> Vec<String> {
    let vs: Vec<String> = match inv["vars"].as_array().filter(|a| !a.is_empty()) {
        Some(a) => a.iter().map(jstr).collect(),
        None => inv.get("var").map(jstr).into_iter().collect(),
    };
    vs.into_iter().flat_map(|v| family.get(&v).cloned().unwrap_or(vec![v])).collect()
}

fn pexpr(s: &str) -> Result<T, String> { parse(s).map_err(|e| format!("cannot parse \"{s}\": {e}")) }

fn when_mask(inv: &Value, g: &Grid) -> Result<Vec<bool>, String> {
    let Some(w) = inv["when"].as_str().filter(|w| !w.is_empty()) else { return Ok(vec![true; g.n()]) };
    let ops = [">=", "<=", "==", "!=", ">", "<"];
    let (i, o) = (1..w.len()).find_map(|i| ops.iter().find(|o| w[i..].starts_with(**o) && w.len() > i + o.len()).map(|o| (i, *o)))
        .ok_or_else(|| format!("cannot read the condition \"{w}\""))?;
    let (a, b) = (g.eval_all(&pexpr(&w[..i])?)?, g.eval_all(&pexpr(&w[i + o.len()..])?)?);
    Ok(a.iter().zip(&b).map(|(x, y)| match o { ">=" => x >= y, "<=" => x <= y, "==" => x == y, "!=" => x != y, ">" => x > y, _ => x < y }).collect())
}

type Fail = (&'static str, String, Map<String, Value>);

/// Probe each declared invariant of a law against `f` (the rate). Returns [(code, message, witness)].
#[allow(clippy::too_many_arguments)]
fn check_invariants(f: &T, spec: &Value, points: &[Vec<String>], roles: &Roles, names: &[String],
                    family: &HashMap<String, Vec<String>>, base: &HashMap<String, f64>) -> Vec<Fail> {
    let mut rng = Rng(0);
    let mut out: Vec<Fail> = vec![];
    let empty = vec![];
    let invs = spec["invariants"].as_array().unwrap_or(&empty);
    for (n, inv) in invs.iter().enumerate() {
        let typ = inv["type"].as_str().unwrap_or("");
        let point: Vec<(String, String)> = points.get(n).map_or(vec![], |ks| ks.iter().map(|k| (k.clone(), jstr(&inv["point"][k]))).collect());
        let r: Result<(), String> = (|| {
            let mut at_point = |point: &[(String, String)], equals: Option<String>, label: String, out: &mut Vec<Fail>| -> Result<(), String> {
                let rest: Vec<String> = names.iter().filter(|r| !point.iter().any(|p| &p.0 == *r)).cloned().collect();
                let mut g = grid(spec, roles, &rest, &mut rng, None, base);
                for (r, e) in point {
                    let v = g.eval_all(&pexpr(e)?)?;
                    g.vars.push((r.clone(), v));
                }
                let v = g.eval_all(f)?;
                let t = match &equals { Some(e) => g.eval_all(&pexpr(e)?)?, None => vec![0.0; g.n()] };
                let ok = when_mask(inv, &g)?;
                let bad_nan = (0..g.n()).find(|&i| ok[i] && !v[i].is_finite());
                let bad = (0..g.n()).find(|&i| ok[i] && v[i].is_finite() && (v[i] - t[i]).abs() > 1e-6 * t[i].abs() + 1e-9);
                if let Some(i) = bad_nan {
                    out.push(("D001", format!("the rate law cannot be evaluated at {label}"), g.witness(i, names)));
                } else if let Some(i) = bad {
                    out.push(("D005", format!("the rate is {} at {label}, where the law promises {} ({})", fmt(v[i]),
                                              equals.as_deref().unwrap_or("0"), fmt(t[i])), g.witness(i, names)));
                }
                Ok(())
            };
            let label = point.iter().map(|(k, v)| format!("{k} = {v}")).collect::<Vec<_>>().join(", ");
            match typ {
                "zero_at" => at_point(&point, None, label, &mut out)?,
                "value_at" => at_point(&point, Some(jstr(&inv["equals"])), label, &mut out)?,
                "zero_at_any_zero" => for var in vars_of(inv, family) {
                    at_point(&[(var.clone(), "0".into())], None, format!("{var} = 0"), &mut out)?;
                },
                "nonnegative" => {
                    let g = grid(spec, roles, names, &mut rng, None, base);
                    let v = g.eval_all(f)?;
                    let ok = when_mask(inv, &g)?;
                    if let Some(i) = (0..g.n()).find(|&i| ok[i] && v[i].is_finite() && v[i] < -1e-12) {
                        out.push(("D002", format!("the rate goes negative ({})", fmt(v[i])), g.witness(i, names)));
                    }
                }
                "monotonic" | "bounded_above" | "sigmoidal" | "limit" => {
                    let vars = if typ == "monotonic" { vars_of(inv, family) } else { vec![jstr(&inv["var"])] };
                    for var in vars {
                        let g = grid(spec, roles, names, &mut rng, Some(&var), base);
                        let v = g.eval_all(f)?;
                        let ok = when_mask(inv, &g)?;
                        let (k, m) = (g.k, g.m);
                        let rowscale: Vec<f64> = (0..k).map(|i| v[i * m..(i + 1) * m].iter().filter(|x| x.is_finite())
                            .map(|x| x.abs()).fold(None, |a: Option<f64>, x| Some(a.map_or(x, |a| a.max(x)))).unwrap_or(0.0)).collect();
                        if typ == "monotonic" {
                            let dir = inv["direction"].as_str().unwrap_or("increasing");
                            let sgn = if dir == "increasing" { 1.0 } else { -1.0 };
                            let bad = (0..k).flat_map(|i| (0..m - 1).map(move |j| (i, j))).find(|&(i, j)| {
                                let d = v[i * m + j + 1] - v[i * m + j];
                                ok[i * m + j + 1] && d.is_finite() && sgn * d < -1e-9 * rowscale[i] - 1e-15
                            });
                            if let Some((i, j)) = bad {
                                let word = if sgn > 0.0 { "falls" } else { "rises" };
                                out.push(("D003", format!("the rate {word} as {var} increases ({} -> {}), but the law says it is {dir} in {var}",
                                                          fmt(v[i * m + j]), fmt(v[i * m + j + 1])), g.witness(i * m + j + 1, names)));
                                break;
                            }
                        } else if typ == "bounded_above" {
                            let eq = jstr(&inv["equals"]);
                            let t = g.eval_all(&pexpr(&eq)?)?;
                            if let Some(i) = (0..g.n()).find(|&i| ok[i] && v[i].is_finite() && v[i] > t[i] * (1.0 + 1e-9) + 1e-12) {
                                out.push(("D004", format!("the rate {} exceeds its ceiling {eq} ({})", fmt(v[i]), fmt(t[i])), g.witness(i, names)));
                            }
                        } else if typ == "sigmoidal" {
                            let x: Vec<f64> = (0..m).map(|j| g.get(j, &var).unwrap_or(f64::NAN)).collect();
                            for r in 0..k {
                                let row = &v[r * m..(r + 1) * m];
                                if !ok[r * m..(r + 1) * m].iter().all(|&b| b) || !row.iter().all(|x| x.is_finite()) { continue; }
                                let d2 = gradient(&gradient(row, &x), &x);
                                let mx = d2.iter().fold(0.0f64, |a, &b| if a.is_nan() || b.is_nan() { f64::NAN } else { a.max(b.abs()) });
                                let s: Vec<f64> = d2.iter().filter(|d| d.abs() > 1e-6 * mx).map(|d| d.signum()).collect();
                                let changes = s.windows(2).filter(|w| w[0] != w[1]).count();
                                if changes != 1 {
                                    out.push(("D007", format!("the curve in {var} has {changes} inflections, where the law promises a sigmoid (exactly one)"),
                                              g.witness(r * m, names)));
                                    break;
                                }
                            }
                        } else {
                            let to = inv.get("to").map_or("inf".into(), jstr);
                            let far = if to == "inf" { 1e12 } else { 1e-12 };
                            let eq = jstr(&inv["equals"]);
                            let te = pexpr(&eq)?;
                            let mut found: Option<(usize, bool, f64, f64)> = None; // (row, nan, lv, t); NaN rows first
                            let mut first_bad = None;
                            for i in 0..k {
                                let cell = i * m;
                                let get = |s: &str| if s == var { Some(far) } else { g.get(cell, s) };
                                let (lv, t) = (eval(f, &get)?, eval(&te, &get)?);
                                if !ok[cell] { continue; }
                                let tol = 1e-3 * (if t.is_nan() { f64::NAN } else { t.abs().max(rowscale[i]) }) + 1e-12;
                                if !lv.is_finite() { if found.is_none() { found = Some((i, true, lv, t)); } }
                                else if (lv - t).abs() > tol && first_bad.is_none() { first_bad = Some((i, false, lv, t)); }
                            }
                            if let Some((i, nan, lv, t)) = found.or(first_bad) {
                                let mut w = g.witness(i * m, names);
                                w.insert(var.clone(), json!(far));
                                let msg = if nan { format!("the rate law cannot be evaluated as {var} -> {to}") }
                                          else { format!("as {var} -> {to} the rate settles at {}, not {eq} ({})", fmt(lv), fmt(t)) };
                                out.push((if nan { "D001" } else { "D004" }, msg, w));
                            }
                        }
                    }
                }
                "symmetric" | "homogeneous" => {
                    let vs = vars_of(inv, family);
                    let g = grid(spec, roles, names, &mut rng, None, base);
                    let v1 = g.eval_all(f)?;
                    let col = |x: &str| g.vars.iter().rev().find(|v| v.0 == x).map(|v| v.1.clone()).ok_or_else(|| format!("no value for \"{x}\""));
                    let mut g2 = Grid { k: g.k, m: g.m, vars: g.vars.clone(), base };
                    let target = if typ == "symmetric" {
                        let (a, b) = (col(&vs[0])?, col(&vs[1])?);
                        g2.vars.push((vs[0].clone(), b));
                        g2.vars.push((vs[1].clone(), a));
                        v1.clone()
                    } else {
                        for x in &vs { let c = col(x)?; g2.vars.push((x.clone(), c.iter().map(|y| y * 2.0).collect())); }
                        let deg = g.eval_all(&pexpr(&inv.get("degree").map_or("1".into(), jstr))?)?;
                        v1.iter().zip(&deg).map(|(v, d)| v * 2f64.powf(*d)).collect()
                    };
                    let v2 = g2.eval_all(f)?;
                    let ok = when_mask(inv, &g)?;
                    if let Some(i) = (0..g.n()).find(|&i| ok[i] && v2[i].is_finite() && target[i].is_finite()
                                                      && (v2[i] - target[i]).abs() > 1e-6 * target[i].abs() + 1e-12) {
                        let msg = if typ == "symmetric" { format!("exchanging {} and {} changes the rate", vs[0], vs[1]) } else {
                            format!("scaling {} by 2 does not scale the rate by 2^{}", vs.join(", "), inv.get("degree").map_or("1".into(), jstr))
                        };
                        out.push(("D007", msg, g.witness(i, names)));
                    }
                }
                _ => {}
            }
            Ok(())
        })();
        if let Err(e) = r { out.push(("D001", format!("the {typ} claim could not be tested: {e}"), Map::new())); }
    }
    out
}

/// np.gradient with coordinates: second-order interior, first-order edges.
fn gradient(f: &[f64], x: &[f64]) -> Vec<f64> {
    let n = f.len();
    if n < 2 { return vec![f64::NAN; n]; }
    (0..n).map(|i| {
        if i == 0 { (f[1] - f[0]) / (x[1] - x[0]) }
        else if i == n - 1 { (f[n - 1] - f[n - 2]) / (x[n - 1] - x[n - 2]) }
        else {
            let (a, b) = (x[i] - x[i - 1], x[i + 1] - x[i]);
            -b / (a * (a + b)) * f[i - 1] + (b - a) / (a * b) * f[i] + a / (b * (a + b)) * f[i + 1]
        }
    }).collect()
}

// ---------------------------------------------------------------- registry

pub struct Law {
    pub spec: Value,
    roles: Roles,
    points: Vec<Vec<String>>,
    tree: T,
    pub layer: &'static str,
    pub file: String,
}
impl Law { pub fn id(&self) -> &str { self.spec["id"].as_str().unwrap_or("") } }

/// A count spec such as "1", ">=1": (op, n).
fn count_spec(s: &str) -> Option<(&'static str, usize)> {
    let s = s.trim();
    let op = [">=", "<=", "==", ">", "<"].into_iter().find(|o| s.starts_with(o));
    let n = s[op.map_or(0, str::len)..].trim();
    (!n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())).then(|| (op.unwrap_or("=="), n.parse().unwrap_or(usize::MAX)))
}

/// -> Law, or (code, message). Codes from RATE_LAW_MANUAL.md section 9.
fn validate_law(spec: Value) -> Result<(Value, Roles, Vec<Vec<String>>, T), (&'static str, String)> {
    for f in ["id", "name", "version", "enabled", "expression", "roles"] {
        if spec.get(f).is_none() { return Err(("R002", format!("missing required field \"{f}\""))); }
    }
    let Some(rmap) = spec["roles"].as_object().filter(|m| !m.is_empty()) else {
        return Err(("R003", "\"roles\" must be a non-empty object".into()));
    };
    let tree = spec["expression"].as_str().ok_or("not a string".to_string()).and_then(parse)
        .map_err(|e| ("R005", format!("expression will not parse: {e}")))?;
    // key order is kept by serde_json's preserve_order (Cargo.toml), as Python dicts keep it
    let roles: Roles = rmap.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    let points: Vec<Vec<String>> = spec["invariants"].as_array().into_iter().flatten()
        .map(|i| i["point"].as_object().map_or(vec![], |m| m.keys().cloned().collect())).collect();
    let exps: HashSet<String> = roles.iter().filter_map(|r| r.1["exponent"].as_str().map(String::from)).collect();
    let mut used: Vec<String> = idents(&tree);
    used.sort();
    used.dedup();
    if let Some(s) = used.iter().find(|s| role(&roles, s).is_none() && !exps.contains(*s) && !builtin(s)) {
        return Err(("R006", format!("\"{s}\" is used in the expression but has no role")));
    }
    if let Some(r) = roles.iter().find(|r| !used.contains(&r.0)) {
        return Err(("R007", format!("role \"{}\" never appears in the expression", r.0)));
    }
    for inv in spec["invariants"].as_array().into_iter().flatten() {
        let t = inv["type"].as_str();
        if !t.is_some_and(|t| INVARIANT_TYPES.contains(&t)) {
            return Err(("R011", format!("unknown invariant type \"{}\"", t.unwrap_or("None"))));
        }
        let named = inv["vars"].as_array().into_iter().flatten().map(jstr)
            .chain(inv.get("var").map(jstr)).chain(inv["point"].as_object().into_iter().flat_map(|m| m.keys().cloned()));
        for v in named {
            if role(&roles, &v).is_none() { return Err(("R009", format!("invariant names \"{v}\", which is not a role"))); }
        }
        let exprs = inv["point"].as_object().into_iter().flat_map(|m| m.values().map(jstr))
            .chain(["equals", "degree"].iter().filter_map(|k| inv.get(*k).map(jstr)));
        for e in exprs {
            if parse(&e).is_err() { return Err(("R010", format!("invariant expression \"{e}\" will not parse"))); }
        }
    }
    for r in spec["sampling"].as_object().into_iter().flat_map(|m| m.keys()) {
        if role(&roles, r).is_none() { return Err(("R012", format!("sampling given for \"{r}\", which is not a role"))); }
    }
    for (k, v) in spec["applicability"].as_object().into_iter().flatten() {
        if ["reactants", "products", "modifiers"].contains(&k.as_str()) && count_spec(&jstr(v)).is_none() {
            return Err(("R013", format!("applicability \"{k}\": \"{}\" is not a count", jstr(v))));
        }
    }
    if spec["generative"] != true {
        let names: Vec<String> = roles.iter().map(|r| r.0.clone()).collect();
        if let Some((code, msg, w)) = check_invariants(&canon(&tree), &spec, &points, &roles, &names, &HashMap::new(), &HashMap::new()).into_iter().next() {
            let at = w.iter().map(|(k, v)| format!("{k}={}", fmt(v.as_f64().unwrap_or(f64::NAN)))).collect::<Vec<_>>().join(", ");
            return Err(("R015", format!("the law does not satisfy its own invariants ({code}: {msg}; at {at})")));
        }
    }
    Ok((spec, roles, points, tree))
}

pub fn user_dir() -> PathBuf { data_dir().join("ratelaws") }

/// Built-in layer, then user layer; later overrides earlier by id. Invalid entries are reported, not used.
pub fn load_registry(user: &Path) -> (Vec<Law>, Vec<Value>) {
    let mut laws: Vec<Law> = vec![];
    let mut rejected = vec![];
    let mut files: Vec<(&'static str, String, Result<String, String>)> =
        BUILTIN_LAWS.iter().map(|(f, t)| ("built-in", format!("built-in:{f}"), Ok(t.to_string()))).collect();
    let mut user_files: Vec<PathBuf> = std::fs::read_dir(user).into_iter().flatten().flatten().map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "json")).collect();
    user_files.sort();
    files.extend(user_files.into_iter().map(|p| ("user", p.display().to_string(), std::fs::read_to_string(&p).map_err(|e| e.to_string()))));
    for (layer, file, text) in files {
        let parsed = text.and_then(|t| serde_json::from_str::<Value>(&t).map_err(|e| e.to_string()));
        let spec = match parsed {
            Ok(x) => x,
            Err(e) => { rejected.push(json!({"id": null, "file": file, "layer": layer, "code": "R001", "message": e})); continue; }
        };
        let id = spec.get("id").cloned().unwrap_or(Value::Null);
        let res = if spec.is_object() { validate_law(spec) } else { Err(("R003", "not an object".into())) };
        match res {
            Err((code, message)) => rejected.push(json!({"id": id, "file": file, "layer": layer, "code": code, "message": message})),
            Ok((spec, roles, points, tree)) => {
                let law = Law { spec, roles, points, tree, layer, file };
                match laws.iter_mut().find(|l| l.id() == law.id()) { Some(l) => *l = law, None => laws.push(law) }
            }
        }
    }
    (laws, rejected)
}

// ---------------------------------------------------------------- model snapshot

struct Rx {
    id: String,
    reactants: Vec<(String, f64, String)>,
    products: Vec<(String, f64, String)>,
    modifiers: Vec<(String, String)>,
    locals: HashSet<String>,
    law: String,
}
struct Model {
    species: HashMap<String, (bool, bool)>, // boundary, constant
    params: HashSet<String>,
    comps: HashSet<String>,
    funcs: Functions,
    rxs: Vec<Rx>,
    values: HashMap<String, f64>,
    rates: HashMap<String, f64>,
}

/// Copy everything out of the RoadRunner once.
fn snapshot(rr: &mut RoadRunner) -> Result<Model, String> {
    let sbml = rr.get_current_sbml()?;
    let doc = sbml_io::read(&sbml).map_err(|d| format!("{d:?}"))?.document;
    let m = doc.model.ok_or("the SBML has no model")?;
    let refs = |v: &[sbml_io::SpeciesReference]| v.iter().map(|r| (r.species.clone(), r.stoichiometry.unwrap_or(f64::NAN), r.id.clone().unwrap_or_default())).collect();
    let rxs = m.reactions.iter().map(|r| Rx {
        id: r.id.clone(),
        reactants: refs(&r.reactants),
        products: refs(&r.products),
        modifiers: r.modifiers.iter().map(|x| (x.species.clone(), x.meta.sbo_term.clone().unwrap_or_default())).collect(),
        locals: r.kinetic_law.iter().flat_map(|k| k.parameters.iter().map(|p| p.id.clone())).collect(),
        law: r.kinetic_law.as_ref().and_then(|k| k.math.as_ref()).map(hwacha_engine::roadrunner_nitro::sbml::edit::formula).unwrap_or_default(),
    }).collect();
    let mut values = HashMap::new();
    for name in m.parameters.iter().map(|p| &p.id).chain(m.compartments.iter().map(|c| &c.id)) {
        if let Ok(v) = rr.get_value(name) { values.insert(name.clone(), v); }
    }
    for s in &m.species {
        if let Ok(v) = rr.get_value(&format!("[{}]", s.id)) { values.insert(s.id.clone(), v); }
    }
    let rates = rr.reaction_rates().map(|v| rr.reaction_ids().into_iter().zip(v).collect()).unwrap_or_default();
    Ok(Model {
        species: m.species.iter().map(|s| (s.id.clone(), (s.boundary_condition == Some(true), s.constant == Some(true)))).collect(),
        params: m.parameters.iter().map(|p| p.id.clone()).collect(),
        comps: m.compartments.iter().map(|c| c.id.clone()).collect(),
        funcs: m.function_definitions.iter().filter_map(|f| match &f.math {
            Some(sbml_io::Math::Lambda { args, body }) => Some((f.id.clone(), (args.clone(), parse(&hwacha_engine::roadrunner_nitro::sbml::edit::formula(body)).ok()?))),
            _ => None,
        }).collect(),
        rxs, values, rates,
    })
}

/// '# @ratelaw <id>' or '// @ratelaw <id>' on the line above a reaction or at the end of its own line.
fn annotations(source: &str) -> HashMap<String, String> {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let mut out = HashMap::new();
    let mut pending: Option<String> = None;
    for line in source.lines() {
        let tag = line.match_indices('#').map(|(i, _)| i + 1).chain(line.match_indices("//").map(|(i, _)| i + 2)).find_map(|i| {
            let rest = line[i..].trim_start().strip_prefix("@ratelaw")?;
            let id: String = rest.trim_start().chars().take_while(|&c| word(c) || c == '.' || c == '-').collect();
            (rest.starts_with(char::is_whitespace) && !id.is_empty()).then_some(id)
        });
        let code = &line[..[line.find('#'), line.find("//")].into_iter().flatten().min().unwrap_or(line.len())];
        let t = code.trim_start();
        let id: String = t.chars().take_while(|&c| word(c)).collect();
        let after = t[id.len()..].trim_start();
        let reaction = !id.is_empty() && after.starts_with(':') && {
            let body = after[1..].split(';').next().unwrap_or("");
            body.contains("->") || body.contains("=>")
        };
        if reaction {
            if let Some(a) = tag.clone().or(pending.clone()) { out.insert(id, a); }
            pending = None;
        } else if tag.is_some() && code.trim().is_empty() {
            pending = tag;
        } else if !code.trim().is_empty() {
            pending = None;
        }
    }
    out
}

// ---------------------------------------------------------------- association and binding

struct View { reactants: Vec<(String, f64, String)>, products: Vec<(String, f64, String)>, inhibitors: Vec<String>, activators: Vec<String>, modifiers: Vec<String> }

fn reaction_view(rx: &Rx, model: &Model, tree: &T) -> View {
    let real = |v: &[(String, f64, String)]| v.iter().filter(|r| !r.0.is_empty() && r.0 != "EmptySet").cloned().collect::<Vec<_>>();
    let (reactants, products) = (real(&rx.reactants), real(&rx.products));
    let declared: Vec<String> = rx.modifiers.iter().map(|m| m.0.clone()).collect();
    let stoich: HashSet<&String> = reactants.iter().chain(&products).map(|r| &r.0).collect();
    let mut inferred: Vec<String> = idents(tree).into_iter()
        .filter(|s| model.species.contains_key(s) && !stoich.contains(s) && !declared.contains(s)).collect();
    inferred.sort();
    inferred.dedup();
    let sbo = |set: &[&str]| rx.modifiers.iter().filter(|m| set.contains(&m.1.as_str())).map(|m| m.0.clone()).collect();
    View { inhibitors: sbo(&INHIBITOR_SBO), activators: sbo(&ACTIVATOR_SBO), modifiers: declared.into_iter().chain(inferred).collect(), reactants, products }
}

fn applies(law: &Law, v: &View) -> (bool, String) {
    let a = &law.spec["applicability"];
    for (k, n) in [("reactants", v.reactants.len()), ("products", v.products.len()), ("modifiers", v.modifiers.len())] {
        if let Some(s) = a.get(k) {
            let ok = count_spec(&jstr(s)).is_some_and(|(o, c)| match o { ">=" => n >= c, "<=" => n <= c, ">" => n > c, "<" => n < c, _ => n == c });
            if !ok { return (false, format!("needs {k} {}, the reaction has {n}", jstr(s))); }
        }
    }
    (true, String::new())
}

/// A family law instantiated for this reaction; a plain law as is. -> (tree, roles, family).
fn effective_law(law: &Law, v: &View) -> (T, Roles, HashMap<String, Vec<String>>) {
    if law.spec["generative"] != true { return (law.tree.clone(), law.roles.clone(), HashMap::new()); }
    let mut roles: Roles = law.roles.iter().filter(|(_, r)| r["kind"] != "species" || r["cardinality"] != "n").cloned().collect();
    let mut family = HashMap::new();
    fn expand(t: &T, law: &Law, v: &View, roles: &mut Roles, family: &mut HashMap<String, Vec<String>>) -> T {
        match t {
            T::Op(k, c) if k == "fn:prod" && c.len() == 1 => {
                let arg = &c[0];
                let r = match arg { T::Op(p, a) if p == "pow" => &a[0], a => a };
                let T::Id(r) = r else { return t.clone() };
                let pos = role(&law.roles, r).map_or(String::new(), |i| jstr(&i["position"]));
                let refs: Vec<(String, f64, String)> = match pos.as_str() {
                    "substrate" => v.reactants.clone(),
                    "product" => v.products.clone(),
                    _ => v.modifiers.iter().map(|m| (m.clone(), 1.0, String::new())).collect(),
                };
                family.insert(r.clone(), refs.iter().map(|x| x.0.clone()).collect());
                let mut factors = vec![];
                for (sp, st, txt) in refs {
                    let info = json!({"kind": "species", "position": pos, "fixed": true, "family": r});
                    match roles.iter_mut().find(|x| x.0 == sp) { Some(x) => x.1 = info, None => roles.push((sp.clone(), info)) }
                    factors.push(if kind(arg) != "pow" || st == 1.0 { T::Id(sp) } else {
                        op("pow", vec![T::Id(sp), if st.is_finite() { T::N(st) } else { T::Id(if txt.is_empty() { "n".into() } else { txt }) }])
                    });
                }
                match factors.len() { 0 => N1, 1 => factors.pop().unwrap(), _ => op("mul", factors) }
            }
            T::Op(k, c) => T::Op(k.clone(), c.iter().map(|x| expand(x, law, v, roles, family)).collect()),
            _ => t.clone(),
        }
    }
    let t = expand(&law.tree, law, v, &mut roles, &mut family);
    (t, roles, family)
}

/// 0 = the role's own name or convention, 10 = another role's (the transposition signal), 1 = no opinion.
/// Per-reaction decorations are ignored, so Vm1, Km_J1 and J1_Km read as Vm and Km.
fn name_oddity(law: &Law, r: &str, name: &str) -> (u32, bool) {
    let conv = &law.spec["naming_conventions"];
    // ponytail: heuristic stem, re.sub(r"^J\d+_|_?J?\d+$", "", name); extend if real models need more
    let mut s = name;
    if let Some(rest) = s.strip_prefix('J') {
        let d = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
        if d > 0 && rest[d..].starts_with('_') { s = &rest[d + 1..]; }
    }
    let tail = (0..s.len()).filter(|&i| s.is_char_boundary(i)).find(|&i| {
        let t = s[i..].strip_prefix('_').unwrap_or(&s[i..]);
        let t = t.strip_prefix('J').unwrap_or(t);
        !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit())
    });
    let stem = &s[..tail.unwrap_or(s.len())];
    let stem = if stem.is_empty() { name } else { stem };
    let names = [name.to_lowercase(), stem.to_lowercase()];
    let called = |r: &str| std::iter::once(r.to_lowercase()).chain(conv[r].as_array().into_iter().flatten().map(|a| jstr(a).to_lowercase()))
        .any(|x| names.contains(&x));
    if called(r) { return (0, false); }
    if law.roles.iter().any(|o| o.0 != r && called(&o.0)) { return (10, true); }
    (1, false)
}

struct Binding {
    score: f64,
    distance: f64,
    map: HashMap<String, String>,
    assign: Vec<(String, Option<String>)>,
    unbound: Vec<String>,
    suspicious: Vec<String>,
    canon: T,
    raw: T,
    same_symbols: bool,
    etree: T,
    ecanon: T,
    roles: Roles,
    family: HashMap<String, Vec<String>>,
    specificity: usize,
    law_ids: HashSet<String>,
}

enum Bound { TooLarge, None, Some(Box<Binding>) }

/// Every role assignment scored by shape (diff cost); names only break ties.
fn bind(law: &Law, rx: &Rx, model: &Model, tree: &T) -> Bound {
    let view = reaction_view(rx, model, tree);
    let (etree, roles, family) = effective_law(law, &view);
    let ecanon = canon(&etree);
    let law_ids: HashSet<String> = idents(&etree).into_iter().collect();
    let mut syms: Vec<String> = vec![];
    for s in idents(tree) { if !syms.contains(&s) { syms.push(s); } }
    let has_comp_role = roles.iter().any(|r| r.1["kind"] == "compartment");
    let params: Vec<&String> = syms.iter().filter(|s| !model.species.contains_key(*s) && !builtin(s)
        && (model.params.contains(*s) || rx.locals.contains(*s) || (has_comp_role && model.comps.contains(*s)))).collect();
    let slots: Vec<(String, Vec<String>)> = roles.iter().map(|(name, r)| {
        let cands: Vec<String> = if r["fixed"] == true { vec![name.clone()] } else if r["kind"] == "species" {
            let ids = |v: &[(String, f64, String)]| v.iter().map(|x| x.0.clone()).collect::<Vec<_>>();
            let c = match r["position"].as_str().unwrap_or("substrate") {
                "substrate" => ids(&view.reactants), "product" => ids(&view.products), "inhibitor" => view.inhibitors.clone(),
                "activator" => view.activators.clone(), "modifier" => view.modifiers.clone(), _ => vec![],
            };
            let mut u: Vec<String> = vec![];
            for x in c { if syms.contains(&x) && !u.contains(&x) { u.push(x); } }
            u
        } else {
            params.iter().filter(|p| r["kind"] != "compartment" || model.comps.contains(**p)).map(|p| (*p).clone()).collect()
        };
        (name.clone(), cands)
    }).collect();
    // Compartment volume factors are not kinetic roles: strip them from a top-level product.
    let mut base = canon(tree);
    let mut stripped: Vec<String> = vec![];
    if !has_comp_role {
        if let T::Op(k, c) = &base {
            if k == "mul" {
                let comp = |f: &T| matches!(f, T::Id(s) if model.comps.contains(s));
                stripped = c.iter().filter(|f| comp(f)).map(|f| if let T::Id(s) = f { s.clone() } else { unreachable!() }).collect();
                if !stripped.is_empty() { base = cmul(c.iter().filter(|f| !comp(f)).cloned().collect()); }
            }
        }
    }
    let raw_ids: Vec<String> = idents(tree).into_iter().filter(|i| !stripped.contains(i)).collect();
    let mut e_ids = idents(&etree);
    e_ids.sort();

    let mut best: Option<Binding> = None;
    let mut count = 0;
    for allow_none in [false, true] {
        // enumerate assignments depth first, candidates in order, then None
        let mut assigns = vec![];
        fn rec(i: usize, slots: &[(String, Vec<String>)], allow_none: bool, cur: &mut Vec<(String, Option<String>)>,
               f: &mut dyn FnMut(&[(String, Option<String>)]) -> bool) -> bool {
            if i == slots.len() { return f(cur); }
            let (name, cands) = &slots[i];
            let opts: Vec<Option<String>> = cands.iter().filter(|c| !cur.iter().any(|x| x.1.as_ref() == Some(*c))).cloned().map(Some)
                .chain(allow_none.then_some(None)).collect();
            for c in opts {
                cur.push((name.clone(), c));
                let go = rec(i + 1, slots, allow_none, cur, f);
                cur.pop();
                if !go { return false; }
            }
            true
        }
        let mut too_large = false;
        rec(0, &slots, allow_none, &mut vec![], &mut |a| {
            count += 1;
            if count > MAX_BINDINGS { too_large = true; return false; }
            assigns.push(a.to_vec());
            true
        });
        if too_large { return Bound::TooLarge; }
        for a in assigns {
            let mut m: HashMap<String, String> = a.iter().filter_map(|(k, v)| v.clone().map(|v| (v, k.clone()))).collect();
            for s in &syms { // unbound model ids keep their names unless that collides
                if !m.contains_key(s) && role(&roles, s).is_some() { m.insert(s.clone(), format!("{s}__model")); }
            }
            let rc = canon(&rename(&base, &m));
            let dist = diff_cost(&rc, &ecanon);
            let mut penalty = 0;
            let mut susp = vec![];
            for (r, name) in &a {
                let info = role(&roles, r).unwrap();
                if let Some(name) = name {
                    if info["fixed"] != true && info["kind"] != "species" {
                        let (o, s) = name_oddity(law, r, name);
                        penalty += o;
                        if s { susp.push(format!("{r} = {name}")); }
                    }
                }
            }
            let unbound: Vec<String> = a.iter().filter(|x| x.1.is_none()).map(|x| x.0.clone()).collect();
            let score = dist + 0.001 * penalty as f64 + 10.0 * unbound.len() as f64;
            if best.as_ref().map_or(true, |b| score < b.score) {
                let mut mapped: Vec<String> = raw_ids.iter().map(|i| m.get(i).cloned().unwrap_or_else(|| i.clone())).collect();
                mapped.sort();
                best = Some(Binding {
                    score, distance: dist, raw: rename(tree, &m), map: m, assign: a, unbound, suspicious: susp, canon: rc,
                    same_symbols: mapped == e_ids, etree: etree.clone(), ecanon: ecanon.clone(), roles: roles.clone(),
                    family: family.clone(), specificity: roles.len(), law_ids: law_ids.clone(),
                });
            }
        }
        if best.as_ref().is_some_and(|b| b.unbound.is_empty()) { break; }
    }
    match best { Some(b) => Bound::Some(Box::new(b)), None => Bound::None }
}

struct Cand<'a> { law: &'a Law, applies: bool, why: String, b: Box<Binding> }

fn floor_of(l: &Law) -> f64 { l.spec["association_floor"].as_f64().filter(|f| *f != 0.0).unwrap_or(FLOOR) }

fn fit(c: &Cand) -> String {
    let d = c.b.distance;
    if d <= 0.0 { return "an exact structural match".into(); }
    if d <= floor_of(c.law) { return format!("a close structural match, distance {d:.3}"); }
    if c.b.same_symbols { return format!("the same symbols as this law but a different shape, distance {d:.3}"); }
    format!("distance {d:.3}")
}

/// Port of DecideAssociation -> (outcome, chosen index, detail).
fn decide(cands: &[Cand], annotated: Option<&String>) -> (&'static str, Option<usize>, String) {
    if let Some(a) = annotated {
        if let Some(i) = cands.iter().position(|c| c.law.id() == a) {
            let c = &cands[i];
            return if c.applies { ("annotated", Some(i), format!("declared by annotation; {}", fit(c))) }
                   else { ("annotated but inapplicable", Some(i), c.why.clone()) };
        }
        return ("annotated but inapplicable", None, format!("the annotation names \"{a}\", which is not available here"));
    }
    let mut ok: Vec<usize> = (0..cands.len()).filter(|&i| {
        let c = &cands[i];
        c.applies && c.b.unbound.is_empty()
            && (c.b.distance <= floor_of(c.law) || (c.b.same_symbols && c.law.spec["association_floor"].as_f64().map_or(true, |f| f == 0.0)))
    }).collect();
    if ok.is_empty() { return ("none", None, "no registered law matches".into()); }
    ok.sort_by(|&a, &b| cands[a].b.score.total_cmp(&cands[b].b.score));
    let best = ok[0];
    if ok.len() > 1 && cands[ok[1]].b.score - cands[best].b.score < MARGIN {
        let second = ok[1];
        let (bb, sb) = (&cands[best].b, &cands[second].b);
        if bb.specificity != sb.specificity {
            let pick = if sb.specificity > bb.specificity { second } else { best };
            return ("inferred", Some(pick), format!("{}, and the more specific of two laws that fit equally well", fit(&cands[pick])));
        }
        if bb.distance > AMBIGUITY_CEILING { return ("none", None, "no registered law matches".into()); }
        return ("ambiguous", None, format!("{} and {} fit equally well (distance {:.3} and {:.3})",
                                           cands[best].law.id(), cands[second].law.id(), bb.distance, sb.distance));
    }
    ("inferred", Some(best), fit(&cands[best]))
}

// ---------------------------------------------------------------- static classification (RateLaw.Static.pas)

#[derive(Default)]
struct F { code: &'static str, severity: &'static str, message: String, found: String, expected: String, suggestion: String, witness: Option<Value> }
fn f3(code: &'static str, severity: &'static str, message: impl Into<String>) -> F { F { code, severity, message: message.into(), ..F::default() } }
fn f6(code: &'static str, severity: &'static str, message: impl Into<String>, found: impl Into<String>, expected: impl Into<String>, suggestion: impl Into<String>) -> F {
    F { code, severity, message: message.into(), found: found.into(), expected: expected.into(), suggestion: suggestion.into(), witness: None }
}

fn static_findings(law: &Law, b: &Binding, rate: &str) -> Vec<F> {
    let mut out = vec![];
    let law_text = if law.spec["generative"] == true { infix(&b.etree) } else { jstr(&law.spec["expression"]) };
    if !b.suspicious.is_empty() {
        out.push(f6("S007", "error", "the rate law has the right shape only if these names are read against their names; they look transposed",
                    b.suspicious.join(", "), law_text.clone(), "check that each parameter is playing the role its name suggests"));
    }
    if sig(&b.canon) != sig(&b.ecanon) {
        let mut pre = vec![];
        diff_trees(&b.raw, &b.etree, None, None, false, &mut pre);
        let pre_sub = pre.iter().any(|d| matches!(d.kind, "operator" | "arity") && same_child_multiset(d.model.as_ref(), d.expect.as_ref()));
        let mut diffs = vec![];
        diff_trees(&b.canon, &b.ecanon, None, None, false, &mut diffs);
        let has = |k: &str| diffs.iter().any(|d| d.kind == k);
        let rearranged = b.same_symbols && has("extra") && has("missing");
        let before = out.len();
        let mut handled: HashSet<String> = HashSet::new();
        let inf = |t: &Option<T>| t.as_ref().map(infix).unwrap_or_else(|| "None".into());
        for d in &diffs {
            let (mt, et) = (inf(&d.model), inf(&d.expect));
            match d.kind {
                "duplicate" => {
                    out.push(f6("S004", "error", format!("\"{mt}\" appears twice where \"{mt}\" and \"{et}\" were expected"),
                                inf(&d.mparent), inf(&d.eparent), format!("one of the two \"{mt}\" should be \"{et}\"")));
                    handled.insert(et);
                }
                "ident" => {
                    out.push(f6("S007", "error", format!("\"{mt}\" appears where \"{et}\" was expected"),
                                if d.mparent.is_some() { inf(&d.mparent) } else { mt.clone() },
                                if d.eparent.is_some() { inf(&d.eparent) } else { et.clone() }, format!("use \"{et}\" here")));
                    handled.insert(et);
                }
                "exponent" => out.push(f6("S008", "error", "the exponent is not the one this law calls for", mt, et.clone(), format!("expected {et}"))),
                "literal" => out.push(f6("S012", "warning", "a number appears here where this law expects a different value", mt, et, "")),
                "extra" if !rearranged => out.push(f6("S006", "warning", "this term is not part of the law", mt, inf(&d.eparent), "")),
                "missing" if !rearranged && !handled.contains(&et) =>
                    out.push(f6("S005", "error", "this part of the law is missing from the rate law", inf(&d.mparent), et.clone(), format!("add {et}"))),
                "operator" | "arity" => out.push(if pre_sub {
                    f6("S003", "error", "the right quantities, combined the wrong way", mt, et.clone(), format!("expected {et} here"))
                } else {
                    f6("S010", "error", "the right quantities, but bracketed differently from this law", rate, law_text.clone(), format!("the law reads {law_text}"))
                }),
                _ => {}
            }
        }
        if rearranged {
            out.push(f6("S010", "error", "the law's own quantities, but put together a different way", rate, law_text.clone(), format!("the law reads {law_text}")));
        }
        if out.len() == before {
            if let Some(d) = pre.iter().find(|d| matches!(d.kind, "operator" | "arity")) {
                let et = inf(&d.expect);
                out.push(f6("S003", "error", "a different arithmetic sign from the one this law uses", inf(&d.model), et.clone(), format!("expected {et} here")));
            }
        }
    }
    for r in &b.unbound {
        out.push(f6("S005", "error", format!("this law needs a {r}, and the rate law has nothing that could be one"), rate, r.clone(), ""));
    }
    if b.suspicious.is_empty() {
        let conv = &law.spec["naming_conventions"];
        for (r, name) in &b.assign {
            let Some(name) = name else { continue };
            let names: Vec<String> = conv[r].as_array().into_iter().flatten().map(jstr).collect();
            if role(&b.roles, r).is_some_and(|i| i["kind"] != "species") && !names.is_empty() && name_oddity(law, r, name).0 == 1 {
                out.push(f6("S011", "info", format!("\"{name}\" plays the {r} role, which is conventionally called {}", names.join(" or ")),
                            name.clone(), r.clone(), ""));
            }
        }
    }
    out
}

// ---------------------------------------------------------------- behavioural pass on the model

fn behavioural_findings(law: &Law, b: &Binding, model: &Model) -> Vec<F> {
    let names: Vec<String> = b.roles.iter().filter(|r| matches!(r.1["kind"].as_str(), Some("species" | "parameter" | "compartment"))).map(|r| r.0.clone()).collect();
    let base: HashMap<String, f64> = model.values.iter().map(|(k, v)| (b.map.get(k).cloned().unwrap_or_else(|| k.clone()), *v))
        .filter(|(k, _)| !names.contains(k)).collect();
    // A symbol the law has no role for (an undeclared catalyst, a lumped constant) makes every law claim fail by
    // construction; testing them would accuse a correct model. Say so instead (S006 already names the term).
    let mut extra: Vec<String> = idents(&b.canon).into_iter().filter(|i| !names.contains(i) && !b.law_ids.contains(i) && !builtin(i)).collect();
    extra.sort();
    extra.dedup();
    if !extra.is_empty() {
        let list = extra.iter().map(|x| format!("\"{}\"", x.replace("__model", ""))).collect::<Vec<_>>().join(", ");
        return vec![F { witness: Some(json!({})), ..f3("D000", "info", format!("behaviour not tested against {}: the rate law also depends on {list}, which the law has no role for", law.id())) }];
    }
    let mut out: Vec<F> = check_invariants(&b.canon, &law.spec, &law.points, &b.roles, &names, &b.family, &base).into_iter()
        .map(|(c, m, w)| F { witness: Some(Value::Object(w)), ..f3(c, "error", m) }).collect();
    let gr = grid(&law.spec, &b.roles, &names, &mut Rng(1), None, &base);
    let (vm, vl) = match gr.eval_all(&b.canon).and_then(|vm| gr.eval_all(&b.ecanon).map(|vl| (vm, vl))) {
        Ok(x) => x,
        Err(e) => { out.push(F { witness: Some(json!({})), ..f3("D001", "error", format!("could not compare with the law: {e}")) }); return out; }
    };
    let fin: Vec<bool> = vm.iter().zip(&vl).map(|(a, b)| a.is_finite() && b.is_finite()).collect();
    let rel: Vec<f64> = (0..gr.n()).map(|i| if fin[i] { (vm[i] - vl[i]).abs() / (vl[i].abs() + 1e-12) } else { 0.0 }).collect();
    let i = (0..rel.len()).fold(0, |b, i| if rel[i] > rel[b] { i } else { b });
    if fin.iter().any(|&x| x) && rel[i] > 1e-6 {
        out.push(F { witness: Some(Value::Object(gr.witness(i, &names))), ..f3("D006", "error", format!(
            "the rate law and {} diverge: up to {}% apart ({} against {})", law.id(), g(100.0 * rel[i].min(1e6), 3), fmt(vm[i]), fmt(vl[i]))) });
    } else if fin.iter().any(|&x| x) && sig(&b.canon) != sig(&b.ecanon) {
        out.push(F { witness: Some(json!({})), ..f3("D008", "info", format!(
            "numerically identical to {} over the sampled range, so any structural difference is one of form only", law.id())) });
    }
    out
}

// ---------------------------------------------------------------- the handler

struct Checked { findings: Vec<Value>, associations: Vec<Value>, applied: Vec<String>, notes: Vec<String>, cancelled: bool }

fn check(model: &Model, laws: &[Law], source: &str, behavioural: bool, ctx: &Ctx) -> Checked {
    let ann = annotations(source);
    let mut c = Checked { findings: vec![], associations: vec![], applied: vec![], notes: vec![], cancelled: false };
    let push = |findings: &mut Vec<Value>, rid: &str, f: F, law: Option<&str>, rate: &str| {
        let mut ev = Map::new();
        ev.insert("code".into(), json!(f.code));
        for (k, v) in [("law", law.unwrap_or("")), ("rateLaw", rate), ("found", &f.found), ("expected", &f.expected), ("suggestion", &f.suggestion)] {
            if !v.is_empty() { ev.insert(k.into(), json!(v)); }
        }
        if let Some(w) = f.witness { ev.insert("witness".into(), w); }
        findings.push(json!({"severity": f.severity, "message": format!("{}: {}", f.code, f.message), "where": format!("reaction {rid}"), "evidence": ev}));
    };
    let enabled: Vec<&Law> = laws.iter().filter(|l| l.spec["enabled"] != false).collect();
    for (n, rx) in model.rxs.iter().enumerate() {
        if ctx.cancelled() { c.cancelled = true; return c; }
        ctx.progress(json!({"done": n, "total": model.rxs.len(), "reaction": rx.id}));
        let (rid, text) = (rx.id.as_str(), rx.law.trim());
        if text.is_empty() {
            push(&mut c.findings, rid, f3("S015", "error", "the reaction has no kinetic law"), None, "");
            continue;
        }
        let tree = match parse(text) {
            Ok(t) => inline(&t, &model.funcs),
            Err(e) => {
                push(&mut c.findings, rid, f3("S016", "info", format!("not checked: the checker cannot read this kinetic law ({e}); the engine can")), None, text);
                continue;
            }
        };
        let mut ids = idents(&tree);
        ids.sort();
        ids.dedup();
        for s in &ids {
            let known = model.species.contains_key(s) || model.params.contains(s) || model.comps.contains(s) || rx.locals.contains(s) || builtin(s);
            if !known { push(&mut c.findings, rid, f3("S014", "error", format!("\"{s}\" is used in the rate law but the model does not define it")), None, text); }
        }
        for (sp, _, _) in &rx.reactants {
            let (bnd, cst) = model.species.get(sp).copied().unwrap_or_default();
            if !sp.is_empty() && sp != "EmptySet" && !ids.contains(sp) && !bnd && !cst {
                push(&mut c.findings, rid, f3("S017", "warning", format!("reactant \"{sp}\" is consumed but the rate law does not depend on it")), None, text);
            }
        }
        let mut cands = vec![];
        for law in &enabled {
            let view = reaction_view(rx, model, &tree);
            let (ok, why) = applies(law, &view);
            if !ok && ann.get(rid).map(String::as_str) != Some(law.id()) { continue; }
            match bind(law, rx, model, &tree) {
                Bound::TooLarge => c.notes.push(format!("{} skipped on reaction {rid}: more than {MAX_BINDINGS} role bindings", law.id())),
                Bound::None => {}
                Bound::Some(b) => cands.push(Cand { law, applies: ok, why, b }),
            }
        }
        let (outcome, chosen, detail) = decide(&cands, ann.get(rid));
        c.associations.push(json!({"reaction": rid, "law": chosen.map(|i| cands[i].law.id()), "outcome": outcome, "detail": detail, "rateLaw": text}));
        if outcome == "ambiguous" {
            push(&mut c.findings, rid, f3("S002", "warning", format!("association ambiguous: {detail}; nothing was checked (add '# @ratelaw <id>' to say which you meant)")), None, text);
        }
        let Some(i) = chosen.filter(|_| outcome != "none" && outcome != "ambiguous") else {
            if outcome != "ambiguous" {
                let f = if ann.contains_key(rid) { f3("S013", "error", detail) } else { f3("S001", "info", "no registered law matches") };
                push(&mut c.findings, rid, f, None, text);
            }
            continue;
        };
        let (law, b) = (cands[i].law, &cands[i].b);
        if !c.applied.iter().any(|a| a == law.id()) { c.applied.push(law.id().into()); }
        if outcome == "annotated but inapplicable" {
            push(&mut c.findings, rid, f3("S013", "error", format!("annotated as {}, but it {detail}", law.id())), Some(law.id()), text);
        }
        for f in static_findings(law, b, text) { push(&mut c.findings, rid, f, Some(law.id()), text); }
        if behavioural {
            for f in behavioural_findings(law, b, model) { push(&mut c.findings, rid, f, Some(law.id()), text); }
        }
    }
    if behavioural {
        for rx in &model.rxs {
            let Some(&r) = model.rates.get(&rx.id) else { continue };
            if r.is_finite() { continue; }
            let mut ids = parse(&rx.law).map(|t| idents(&t)).unwrap_or_default();
            ids.sort();
            ids.dedup();
            let w: Map<String, Value> = ids.iter().filter_map(|i| model.values.get(i).map(|v| (i.clone(), json!(v)))).collect();
            let rs = if r.is_nan() { "nan".to_string() } else { g(r, 17) };
            push(&mut c.findings, &rx.id, F { witness: Some(Value::Object(w)), ..f3("D101", "error", format!(
                "the rate law evaluates to {rs} at the model's starting values, so the reaction cannot be simulated from time zero")) }, None, &rx.law);
        }
    }
    c.applied.sort();
    c
}

pub fn run(ctx: &Ctx, payload: &Value) -> Result<Value, Error> { run_with(ctx, payload, &user_dir()) }

/// `run` with the user law layer read from `user`.
pub fn run_with(ctx: &Ctx, payload: &Value, user: &Path) -> Result<Value, Error> {
    let t0 = Instant::now();
    let behavioural = payload["behavioural"].as_bool().unwrap_or(false);
    let passes: Vec<&str> = if behavioural { vec!["structural", "behavioural"] } else { vec!["structural"] };
    let label = if behavioural { "Structure and behaviour" } else { "Structure only" };
    let (laws, rejected) = load_registry(user);
    let registry = json!({"laws": laws.iter().map(|l| json!({"id": l.id(), "name": l.spec["name"], "layer": l.layer, "enabled": l.spec["enabled"] != false})).collect::<Vec<_>>(),
                          "rejected": rejected, "userDir": user.display().to_string()});
    let mut limitations: Vec<String> = [
        "Canonical form normalises writing, not algebra: an equivalent rewrite of a registered law can be reported as a regrouping (S010); the behavioural pass then says D008 (form only) or D006 (genuinely different).",
        "Inhibitor and activator roles bind only to modifiers declared with -| or -o; undeclared modifiers fill only 'modifier' roles.",
        "Rules are not resolved: a rate law that refers to an assignment-rule variable is compared as written.",
        "The project-folder law layer is not loaded (the checker is not told where the model file lives).",
    ].map(String::from).to_vec();
    limitations.push(if behavioural {
        "Behavioural checks are heuristic: they sample a finite grid (log-spaced species 1e-3..1e3, parameters 1e-2..1e2 unless the law says otherwise); a claim that holds on the grid can still fail elsewhere.".into()
    } else {
        "Behavioural pass not run (payload behavioural=false); 'no problems' covers structure only.".into()
    });
    let src = ctx.source().unwrap_or_default(); // pin the source with the model
    let model = match ctx.fresh_model().and_then(|mut rr| snapshot(&mut rr).map_err(Error::value)) {
        Ok(m) => m,
        Err(e) => return Ok(json!({"tool": "ratelaws", "verdict": "error", "summary": format!("Could not load the model: {}", e.message),
            "findings": [], "limitations": limitations, "runtimeSec": t0.elapsed().as_secs_f64(), "passes": passes,
            "associations": [], "lawsApplied": [], "registry": registry})),
    };
    let mut c = check(&model, &laws, &src, behavioural, ctx);
    c.notes.sort();
    c.notes.dedup();
    limitations.extend(c.notes);
    for r in &rejected {
        let name = r["id"].as_str().map(String::from).unwrap_or_else(|| Path::new(r["file"].as_str().unwrap_or("")).file_name().map_or(String::new(), |f| f.to_string_lossy().into()));
        c.findings.push(json!({"severity": "warning", "where": null, "evidence": r, "message": format!(
            "{}: rate law {name} ({}) was rejected and not used: {}", jstr(&r["code"]), jstr(&r["layer"]), jstr(&r["message"]))}));
    }
    let (errors, warns, _) = crate::common::counts(&c.findings);
    let nrx = model.rxs.len();
    let nassoc = c.associations.iter().filter(|a| !a["law"].is_null()).count();
    let verdict = if nrx == 0 { "inconclusive" } else if errors > 0 { "fail" } else if c.applied.is_empty() { "inconclusive" } else { "pass" };
    let summary = if nrx == 0 { format!("{label}: the model has no reactions to check.") } else {
        format!("{label}: {errors} error(s), {warns} warning(s) over {nrx} reaction(s); {nassoc} matched a registered law{}.",
                if c.applied.is_empty() { ", so nothing was checked against one" } else { "" })
    };
    let mut report = json!({"tool": "ratelaws", "verdict": verdict, "summary": summary, "findings": c.findings, "limitations": limitations,
        "runtimeSec": (t0.elapsed().as_secs_f64() * 1000.0).round() / 1000.0, "passes": passes, "associations": c.associations,
        "lawsApplied": c.applied, "registry": registry});
    if c.cancelled { report["cancelled"] = json!(true); }
    Ok(report)
}
