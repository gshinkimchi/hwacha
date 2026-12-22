//! Calibration (fit model to data): `calib.parseData`, `calib.suggestMapping`, `calib.suggestParameters`,
//! `calib.validate`, `calib.fit`, `calib.profile`, `calib.bootstrap`, `calib.importPetab`. Port of server/features/calibration*.py; problem and result shapes in
//! docs/CONTRACTS.md, design and statistics in docs/CALIBRATION.md. `calib.script` returns the
//! standalone Python reproduction script as text (for the user's own Python; Hwacha never runs it).
//!
//! ```
//! use hwacha_engine::{serde_json::json, Ctx};
//! let ctx = Ctx::for_source("J1: S1 -> ; k1*S1; S1 = 10; k1 = 0.3").unwrap();
//! let t: Vec<f64> = (0..11).map(|i| i as f64).collect();
//! let y: Vec<f64> = t.iter().map(|t| 10.0 * (-0.5 * t).exp()).collect();
//! let problem = json!({"experiments": [{"id": "e", "time": t, "observables": {"S1": {"values": y}}}],
//!     "parameters": [{"id": "k1", "value": 0.3, "lower": 0.01, "upper": 10, "scale": "log10"}]});
//! let fit = hwacha_calibration::handlers().into_iter().find(|h| h.0 == "calib.fit").unwrap().1;
//! let r = fit(&ctx, &json!({"problem": problem})).unwrap();
//! assert!((r["parameters"][0]["estimate"].as_f64().unwrap() - 0.5).abs() < 1e-4, "{r}");
//! ```
pub mod data;
pub mod expr;
mod nitro;
pub mod opt;

use hwacha_engine::{serde_json::{json, Value}, Ctx, Error, Handler, RoadRunner};
use rayon::prelude::*;
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Instant;

pub const PENALTY: f64 = 1e5;
pub const COND_MAX: f64 = 1e8;
pub const FINE_POINTS: usize = 201;
/// dose-response curve grid size
pub const DOSE_POINTS: usize = 200;
/// Every method runs on the engine's fitting core (src/nitro.rs).
pub const METHODS: [&str; 10] = ["trf", "lm", "lbfgsb", "nelder", "de", "multistart", "hybrid", "ultra", "pso", "shade"];
pub const OBJECTIVES: [&str; 3] = ["sse", "wlsq", "gauss_nll"];
pub const WEIGHTINGS: [&str; 5] = ["uniform", "mean", "meansq", "sd", "estimate"];

pub fn handlers() -> Vec<(&'static str, Handler)> {
    vec![("calib.parseData", data::parse_data), ("calib.suggestMapping", data::suggest_mapping),
         ("calib.suggestParameters", h_suggest), ("calib.validate", h_validate), ("calib.fit", h_fit),
         ("calib.profile", h_profile), ("calib.bootstrap", h_bootstrap),
         ("calib.script", h_script), ("calib.importPetab", h_import_petab)]
}

// ---------------------------------------------------------------- Python-compatible text

/// printf `%.{prec}g`.
pub fn fmt_g(v: f64, prec: usize) -> String {
    if v == 0.0 { return if v.is_sign_negative() { "-0".into() } else { "0".into() }; }
    if !v.is_finite() { return if v.is_nan() { "nan".into() } else if v > 0.0 { "inf".into() } else { "-inf".into() }; }
    let e = format!("{:.*e}", prec - 1, v);
    let (m, x) = e.split_once('e').unwrap();
    let x: i32 = x.parse().unwrap();
    let strip = |s: &str| if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.').to_string() } else { s.to_string() };
    if x >= -4 && x < prec as i32 { strip(&format!("{:.*}", (prec as i32 - 1 - x) as usize, v)) } else { format!("{}e{}{:02}", strip(m), if x < 0 { '-' } else { '+' }, x.abs()) }
}

/// Python repr(float).
pub fn py_float(v: f64) -> String {
    if !v.is_finite() { return fmt_g(v, 6); }
    if v == 0.0 { return if v.is_sign_negative() { "-0.0".into() } else { "0.0".into() }; }
    let e = format!("{v:e}");
    let (m, x) = e.split_once('e').unwrap();
    let x: i32 = x.parse().unwrap();
    if (-4..16).contains(&x) { let s = format!("{v}"); if s.contains('.') { s } else { s + ".0" } } else { format!("{m}e{}{:02}", if x < 0 { '-' } else { '+' }, x.abs()) }
}

/// Python str() of a JSON value (numbers as Python prints int / float).
pub fn py_str(v: &Value) -> String {
    match v {
        Value::Null => "None".into(),
        Value::Bool(b) => if *b { "True" } else { "False" }.into(),
        Value::Number(n) if n.is_f64() => py_float(n.as_f64().unwrap()),
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// Python repr() of a JSON value.
pub fn py_repr(v: &Value) -> String { if let Value::String(s) = v { expr::py_repr(s) } else { py_str(v) } }

fn truthy(v: Option<&Value>, default: bool) -> bool {
    match v {
        None => default,
        Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64() != Some(0.0),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
    }
}

/// Python float(x) of a JSON value.
fn float(v: &Value) -> Result<f64, String> {
    match v {
        Value::Number(n) => Ok(n.as_f64().unwrap()),
        Value::Bool(b) => Ok(*b as u8 as f64),
        Value::String(s) => s.trim().parse().map_err(|_| format!("could not convert string to float: {}", expr::py_repr(s))),
        Value::Null => Err("float() argument must be a string or a real number, not 'NoneType'".into()),
        _ => Err("float() argument must be a string or a real number".into()),
    }
}

/// list of numbers / null -> values with NaN for null
/// A condition value: a number, or the id of a problem parameter (a condition parameter, which need not be in the model).
enum Cv { Num(f64), Par(String) }
fn cond_value(v: &Value) -> Result<Cv, String> {
    match v { Value::String(s) if s.trim().parse::<f64>().is_err() => Ok(Cv::Par(s.trim().to_string())), _ => float(v).map(Cv::Num) }
}
/// The parameters some condition value names.
fn cond_pars(problem: &Value) -> Vec<String> {
    problem["experiments"].as_array().into_iter().flatten()
        .flat_map(|e| obj(&e["conditions"]).into_iter().filter_map(|(_, v)| match cond_value(v) { Ok(Cv::Par(p)) => Some(p), _ => None })).collect()
}

fn arr(v: &Value) -> Result<Vec<f64>, String> {
    v.as_array().map_or(Ok(vec![]), |a| a.iter().map(|x| if x.is_null() { Ok(f64::NAN) } else { float(x) }).collect())
}

fn obj(v: &Value) -> Vec<(&String, &Value)> { v.as_object().map_or(vec![], |o| o.iter().collect()) }

// ---------------------------------------------------------------- weighting

/// An experiment's weighting: its own, else what the old top-level `objective` meant (`sse` uniform, `wlsq` the
/// imported sd, internally "imported"; `gauss_nll` estimate), else relative to the mean.
fn weighting<'a>(problem: &'a Value, e: &'a Value) -> &'a str {
    e["weighting"].as_str().unwrap_or(match problem["objective"].as_str() {
        Some("sse") => "uniform", Some("wlsq") => "imported", Some("gauss_nll") => "estimate", _ => "mean" })
}

/// An old `objective:"sse"` payload (no `weighting`): uniform weights that ignore any imported sd, as before.
fn ignores_sd(problem: &Value, e: &Value) -> bool { e["weighting"].as_str().is_none() && problem["objective"] == "sse" }

fn multiplier(e: &Value) -> f64 { e["multiplier"].as_f64().unwrap_or(1.0) }

/// Per-point sigma of one observable: the imported sd where given, else from the weighting over the observed values
/// (a zero or undefined mean or SD falls back to 1), divided by sqrt(multiplier). A point whose sd is null (NaN) takes
/// the weighting's sigma. None: estimated in the fit.
fn sigma_of(w: &str, mult: f64, y: &[f64], sd: Option<&Vec<f64>>) -> Option<Vec<f64>> {
    let v: Vec<f64> = y.iter().copied().filter(|v| v.is_finite()).collect();
    let n = v.len() as f64;
    let mean = v.iter().sum::<f64>() / n;
    let s = match w {
        "estimate" => None,
        "mean" => Some(v.iter().map(|x| x.abs()).sum::<f64>() / n),
        "meansq" => Some((v.iter().map(|x| x * x).sum::<f64>() / n).sqrt()),
        "sd" => Some((v.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / (n - 1.0)).sqrt()),
        _ => Some(1.0),
    }.map(|s| if s > 0.0 && s.is_finite() { s } else { 1.0 } / mult.sqrt());
    match sd {
        Some(sd) => Some(sd.iter().map(|x| if x.is_nan() { s.unwrap_or(f64::NAN) } else { x / mult.sqrt() }).collect()),
        None => s.map(|s| vec![s; y.len()]),
    }
}

/// Each observable's per-point sigma, experiments in order (NaN where it is estimated).
pub fn sigmas(problem: &Value) -> Result<Vec<Vec<f64>>, String> {
    let mut out = vec![];
    for e in problem["experiments"].as_array().map_or(&[][..], |a| a) {
        for (_, o) in obj(&e["observables"]) {
            let y = arr(&o["values"])?;
            let sd = match o.get("sd").filter(|s| !s.is_null() && !ignores_sd(problem, e)) { Some(s) => Some(arr(s)?), None => None };
            out.push(sigma_of(weighting(problem, e), multiplier(e), &y, sd.as_ref()).unwrap_or(vec![f64::NAN; y.len()]));
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------- model ids

fn model_ids(rr: &RoadRunner) -> HashMap<String, String> {
    let mut ids = HashMap::new();
    for s in rr.floating_ids().into_iter().chain(rr.boundary_ids()) { ids.insert(s.clone(), format!("[{s}]")); }
    for s in rr.global_parameter_ids().into_iter().chain(rr.compartment_ids()).chain(rr.reaction_ids()) { ids.insert(s.clone(), s); }
    ids.insert("time".into(), "time".into());
    ids
}

/// 'init([S1])' / '[S1]' / 'S1' -> 'S1'.
fn base_id(key: &str) -> String {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let re = RE.get_or_init(|| regex::Regex::new(r"\A\s*(?:init\(\s*)?\[?\s*(\w+)\s*\]?\s*\)?\s*\z").unwrap());
    re.captures(key).map_or(key.to_string(), |c| c[1].to_string())
}

// ---------------------------------------------------------------- validation

/// Returns (errors, warnings). `rr` is a scratch RoadRunner (conditions are trial-applied to it).
pub fn validate_problem(problem: &Value, rr: &mut RoadRunner) -> (Vec<String>, Vec<String>) {
    let (mut errors, mut warnings) = (vec![], vec![]);
    let ids = model_ids(rr);
    let exps = problem["experiments"].as_array().cloned().unwrap_or_default();
    let params = problem["parameters"].as_array().cloned().unwrap_or_default();
    let objective = problem.get("objective").cloned().unwrap_or(json!("sse"));
    let method = problem.get("method").cloned().unwrap_or(json!("trf"));
    let (obj_s, meth_s) = (objective.as_str().unwrap_or(""), method.as_str().unwrap_or(""));
    if !OBJECTIVES.contains(&obj_s) { errors.push(format!("objective {} is not one of {}", py_repr(&objective), OBJECTIVES.join(", "))); }
    if meth_s == "dual_annealing" { errors.push("dual_annealing was removed; use de or pso".into()); }
    else if !METHODS.contains(&meth_s) { errors.push(format!("method {} is not one of {}", py_repr(&method), METHODS.join(", "))); }
    if let Some(g) = problem["options"].get("global").filter(|g| !g.is_null()) {
        if !["de", "pso", "shade"].contains(&g.as_str().unwrap_or("")) { errors.push(format!("options.global {} is not one of de, pso, shade", py_repr(g))); }
    }
    if exps.is_empty() { errors.push("no experiments".into()); }
    let mut seen = vec![];
    let (mut n_points, mut missing_imported, mut missing_est) = (0usize, false, false);
    let mut defaults: Vec<(String, f64)> = vec![];
    for e in &exps {
        let eid = e.get("id").cloned().unwrap_or(Value::Null);
        if !truthy(Some(&eid), false) || seen.contains(&eid) { errors.push(format!("experiment id {} is missing or duplicated", py_repr(&eid))); }
        seen.push(eid.clone());
        let eid = py_str(&eid);
        // the engine names dose rows <exp>__dose<i> and curve points <exp>__curve<i>
        if eid.contains("__dose") || eid.contains("__curve") { errors.push(format!("experiment id '{eid}' contains '__dose' or '__curve', reserved for dose-response rows")); }
        let w = weighting(problem, e);
        if e.get("weighting").is_some_and(|v| !v.is_null() && !v.as_str().is_some_and(|w| WEIGHTINGS.contains(&w))) {
            errors.push(format!("{eid}: weighting {} is not one of {}", py_repr(&e["weighting"]), WEIGHTINGS.join(", ")));
        }
        if e.get("multiplier").is_some_and(|v| !v.is_null() && !v.as_f64().is_some_and(|m| m > 0.0 && m.is_finite())) { errors.push(format!("{eid}: multiplier must be a positive number")); }
        let t = match arr(&e["time"]) { Ok(t) => t, Err(m) => { errors.push(format!("{eid}: time: {m}")); continue; } };
        let dose = e.get("kind").filter(|k| !k.is_null() && **k != "time");
        if let Some(k) = dose.filter(|k| **k != "dose") { errors.push(format!("{eid}: kind {} is not one of time, dose", py_repr(k))); }
        else if dose.is_some() {
            let d = base_id(e["dose"].as_str().unwrap_or(""));
            if !rr.boundary_ids().contains(&d) && !rr.global_parameter_ids().contains(&d) {
                errors.push(format!("{eid}: dose {} is not a boundary species or parameter of the model", py_repr(&e["dose"])));
            }
        }
        if t.is_empty() { errors.push(format!("{eid}: no time points")); }
        else if dose.is_some() { if !t.iter().all(|v| v.is_finite()) { errors.push(format!("{eid}: dose values must be finite")); } }
        else if !t.iter().all(|v| v.is_finite()) || t.windows(2).any(|w| w[1] - w[0] <= 0.0) || t[0] < 0.0 {
            errors.push(format!("{eid}: time must be finite, non-negative and strictly increasing"));
        }
        for (k, v) in obj(&e["conditions"]) {
            // a condition parameter: trial-applied at its value, if it has one
            let par = match cond_value(v) { Ok(Cv::Par(p)) => params.iter().find(|q| q["id"] == p.as_str()).map(Some), _ => Some(None) };
            let Some(par) = par else { errors.push(format!("{eid}: condition {k} = {} is not a number or a problem parameter", py_repr(v))); continue };
            let r = (|| -> Result<(), String> {
                rr.reset_all()?;
                let d = rr.get_value(k)?;
                if !defaults.iter().any(|(x, _)| x == k) { defaults.push((k.clone(), d)); }
                match par {
                    None => rr.set_value(k, float(v)?),
                    Some(q) => match q.get("value").filter(|x| !x.is_null()) { Some(x) => rr.set_value(k, float(x)?), None => Ok(()) },
                }
            })();
            if let Err(ex) = r { errors.push(format!("{eid}: condition {k} = {} cannot be applied ({ex})", py_repr(v))); }
        }
        let obs = obj(&e["observables"]);
        if obs.is_empty() { errors.push(format!("{eid}: no observables")); }
        for (oid, o) in obs {
            let ex = o.get("expr").filter(|x| truthy(Some(x), false)).and_then(Value::as_str).unwrap_or(oid);
            match expr::parse(ex) {
                Ok((_, names)) => {
                    let mut bad: Vec<&String> = names.iter().filter(|n| !ids.contains_key(*n)).collect();
                    bad.sort();
                    if !bad.is_empty() { errors.push(format!("{eid}/{oid}: unknown model id(s) {}", bad.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", "))); }
                }
                Err(m) => errors.push(format!("{eid}/{oid}: bad expression ({m})")),
            }
            let vals = arr(&o["values"]).unwrap_or_default();
            if vals.len() != t.len() { errors.push(format!("{eid}/{oid}: {} values for {} time points", vals.len(), t.len())); continue; }
            if !vals.is_empty() && !vals.iter().any(|v| v.is_finite()) { errors.push(format!("{eid}: column '{oid}' has no values")); }
            n_points += vals.iter().filter(|v| v.is_finite()).count();
            match o.get("sd").filter(|s| !s.is_null()) {
                None => { missing_imported |= w == "imported"; missing_est |= w == "estimate"; }
                Some(sd) => {
                    let sd = arr(sd).unwrap_or_default();
                    if sd.len() != t.len() { errors.push(format!("{eid}/{oid}: sd length {} != {}", sd.len(), t.len())); }
                    // a null sd (NaN) takes the weighting's sigma; imported and estimated weighting have none to give
                    else if (0..sd.len()).any(|i| vals[i].is_finite() && !(sd[i] > 0.0 && sd[i].is_finite()) && !(sd[i].is_nan() && !["imported", "estimate"].contains(&w))) {
                        // only null sds wrong under estimate: some points have an sd, the rest none
                        let partial = w == "estimate" && (0..sd.len()).all(|i| !vals[i].is_finite() || sd[i].is_nan() || (sd[i] > 0.0 && sd[i].is_finite()));
                        errors.push(if partial { format!("{eid}/{oid}: Estimate noise needs every point's sd or none") } else { format!("{eid}/{oid}: sd must be positive wherever a value is given") });
                    }
                }
            }
        }
    }
    if missing_imported { errors.push("wlsq needs sd for every observable; use sse or gauss_nll (which estimates sigma) otherwise".into()); }
    if missing_est && (meth_s == "trf" || meth_s == "lm") {
        errors.push("gauss_nll with unknown sd is not a sum of squares; choose lbfgsb, nelder, de, pso or multistart/hybrid with local lbfgsb".into());
    }
    let local = problem["options"].get("local").and_then(Value::as_str);
    if missing_est && ["multistart", "hybrid", "ultra"].contains(&meth_s) && matches!(local, Some("trf" | "lm")) {
        warnings.push(format!("gauss_nll with unknown sd is not a sum of squares; local optimizer {} replaced by lbfgsb", local.unwrap()));
    }
    let pids: Vec<String> = params.iter().filter(|p| truthy(p.get("fit"), true) || p.get("value").is_some_and(|v| !v.is_null()))
        .map(|p| py_str(p.get("id").unwrap_or(&Value::Null))).collect();
    for e in &exps {
        let dose = e["dose"].as_str().filter(|_| e["kind"] == "dose").map(|d| (d.to_string(), Value::Null));
        for (k, _) in obj(&e["conditions"]).into_iter().chain(dose.as_ref().map(|(k, v)| (k, v))) {
            let b = base_id(k);
            if pids.contains(&b) {
                errors.push(format!("{}: condition {k} targets parameter {b}, which is fixed or fitted and would overwrite the condition", py_str(e.get("id").unwrap_or(&Value::Null))));
            }
        }
    }
    let globals = rr.global_parameter_ids();
    let cpars = cond_pars(problem);
    let mut n_fit = 0;
    for p in &params {
        let pid_v = p.get("id").cloned().unwrap_or(Value::Null);
        let pid = py_str(&pid_v);
        let in_model = pid_v.is_string() && (globals.contains(&pid) || (ids.contains_key(&pid) && pid != "time"));
        if !in_model && !cpars.contains(&pid) {
            errors.push(format!("parameter {} is not in the model", py_repr(&pid_v)));
            continue;
        }
        if !in_model && !truthy(p.get("fit"), true) && p.get("value").is_none_or(|v| float(v).is_err()) {
            errors.push(format!("{pid}: a condition parameter needs fit: true or a value"));
        }
        let r = (|| -> Result<(), String> {
            if !in_model { return p.get("value").filter(|v| !v.is_null()).map_or(Ok(()), |v| float(v).map(|_| ())); }
            rr.reset_all()?;
            let cur = rr.get_value(&pid)?;
            rr.set_value(&pid, match p.get("value") { Some(v) => float(v)?, None => cur })
        })();
        if let Err(ex) = r { errors.push(format!("parameter {pid}: cannot be set ({ex})")); }
        if !truthy(p.get("fit"), true) { continue; }
        n_fit += 1;
        let num = |k: &str| p.get(k).filter(|v| !v.is_null());
        let (lo, hi, v) = (num("lower"), num("upper"), num("value"));
        let (lof, hif) = (lo.and_then(|x| float(x).ok()), hi.and_then(|x| float(x).ok()));
        let (Some(lof), Some(hif)) = (lof, hif) else { errors.push(format!("{pid}: need lower < upper")); continue };
        if !(lof < hif) { errors.push(format!("{pid}: need lower < upper")); continue; }
        if p.get("scale").and_then(Value::as_str) == Some("log10") && lof <= 0.0 { errors.push(format!("{pid}: log10 scale needs lower > 0")); }
        if let Some(vf) = v.and_then(|x| float(x).ok()) {
            if !(lof <= vf && vf <= hif) {
                warnings.push(format!("{pid}: start value {} is outside [{}, {}] and will be clipped", py_str(v.unwrap()), py_str(lo.unwrap()), py_str(hi.unwrap())));
            }
        }
        if p.get("boundSource").and_then(Value::as_str) == Some("heuristic") {
            warnings.push(format!("{pid}: bounds [{}, {}] are a heuristic guess, not prior knowledge", fmt_g(lof, 6), fmt_g(hif, 6)));
        }
    }
    if !params.is_empty() && n_fit == 0 { errors.push("no parameter has fit: true".into()); }
    if params.is_empty() { errors.push("no parameters".into()); }
    if n_fit > 0 && n_points > 0 && n_points <= n_fit { errors.push(format!("{n_points} data points for {n_fit} fitted parameters: underdetermined")); }
    for (k, v) in defaults { let _ = rr.set_value(&k, v); }
    let _ = rr.reset_all();
    (errors, warnings)
}

// ---------------------------------------------------------------- compiled problem

/// `sigma`: per point (None: estimated); `rel`: the sigma is a relative weight (rescaled by the noise scale), not an imported sd
struct Obs { id: String, expr: expr::Expr, cols: Vec<usize>, y: Vec<f64>, sigma: Option<Vec<f64>>, rel: Vec<bool>, mask: Vec<bool> }
/// `dose`: a dose-response experiment sweeps this boundary species or parameter over `t`, measured at steady state
/// `cond`: a fixed condition parameter is already its number; `Par` names a fitted one
struct Exp { id: String, cond: Vec<(String, Cv)>, t: Vec<f64>, obs: Vec<Obs>, sel: Vec<String>, dose: Option<String> }

/// residuals (sim - data at observed points) per observable, in experiment order (PENALTY where a simulation failed)
struct Raw { r: Vec<Vec<f64>> }

/// theta (fitted parameters in scaled space) -> observables / residuals. Simulations run on private
/// RoadRunners (one per worker thread, from a pool), so batches of points run in parallel.
pub struct Problem {
    source: String,
    objective: String,
    fixed: Vec<(String, f64)>,
    ids: Vec<String>,
    log: Vec<bool>,
    lo: Vec<f64>,
    hi: Vec<f64>,
    theta0: Vec<f64>,
    exps: Vec<Exp>,
    cond_defaults: Vec<(String, f64)>,
    /// fitted condition parameters: in `ids`, not in the model (never set on a RoadRunner)
    cpars: Vec<String>,
    pool: Mutex<Vec<RoadRunner>>,
}

impl Problem {
    /// `problem` must have passed validate_problem on `rr`, a model loaded from `source`.
    pub fn new(problem: &Value, source: &str, mut rr: RoadRunner) -> Result<Problem, String> {
        let ids = model_ids(&rr);
        let params = problem["parameters"].as_array().cloned().unwrap_or_default();
        let mut fixed = vec![];
        let mut fit = vec![];
        for p in &params {
            if !truthy(p.get("fit"), true) { if let Some(v) = p.get("value").filter(|v| !v.is_null()) { fixed.push((py_str(&p["id"]), float(v)?)); } } else { fit.push(p.clone()); }
        }
        // condition parameters not in the model: a fixed one becomes its number in each condition, a fitted one stays a name
        let cpars: Vec<String> = cond_pars(problem).into_iter().filter(|p| !ids.contains_key(p)).collect();
        let cfixed = fixed.clone(); // any fixed parameter a condition names (in the model or not)
        fixed.retain(|f| !cpars.contains(&f.0));
        let pids: Vec<String> = fit.iter().map(|p| py_str(&p["id"])).collect();
        let log: Vec<bool> = fit.iter().map(|p| p["scale"].as_str() == Some("log10")).collect();
        let to_t = |x: f64, l: bool| if l { x.log10() } else { x };
        let lo: Vec<f64> = fit.iter().zip(&log).map(|(p, &l)| Ok(to_t(float(&p["lower"])?, l))).collect::<Result<_, String>>()?;
        let hi: Vec<f64> = fit.iter().zip(&log).map(|(p, &l)| Ok(to_t(float(&p["upper"])?, l))).collect::<Result<_, String>>()?;
        let mut theta0 = vec![];
        for (j, p) in fit.iter().enumerate() {
            let t = match p.get("value").filter(|v| !v.is_null()) {
                Some(v) => to_t(float(v)?, log[j]),
                None if cpars.contains(&pids[j]) => (lo[j] + hi[j]) / 2.0, // no model value to start from
                None => to_t(rr.get_value(&pids[j])?, log[j]),
            };
            // a start of 0 on log10 (-inf) clamps to the lower bound; a negative one (NaN) goes there too
            theta0.push(if t.is_nan() { lo[j] } else { t.clamp(lo[j], hi[j]) });
        }
        rr.reset_all()?;
        let mut cond_defaults: Vec<(String, f64)> = vec![];
        let mut exps = vec![];
        let mut estimate = false;
        for e in problem["experiments"].as_array().cloned().unwrap_or_default() {
            let (w, mult) = (weighting(problem, &e), multiplier(&e));
            estimate |= w == "estimate";
            let cond: Vec<(String, Cv)> = obj(&e["conditions"]).into_iter().map(|(k, v)| Ok((k.clone(), match cond_value(v)? {
                Cv::Par(p) => match cfixed.iter().find(|f| f.0 == p) { Some(f) => Cv::Num(f.1), None => Cv::Par(p) },
                n => n,
            }))).collect::<Result<_, String>>()?;
            for (k, _) in &cond { if !cond_defaults.iter().any(|(x, _)| x == k) { cond_defaults.push((k.clone(), rr.get_value(k)?)); } }
            let mut parsed = vec![];
            for (oid, o) in obj(&e["observables"]) {
                let ex = o.get("expr").filter(|x| truthy(Some(x), false)).and_then(Value::as_str).unwrap_or(oid);
                let (tree, names) = expr::parse(ex)?;
                let y = arr(&o["values"])?;
                let sd = match o.get("sd").filter(|s| !s.is_null() && !ignores_sd(problem, &e)) { Some(s) => Some(arr(s)?), None => None };
                let rel: Vec<bool> = (0..y.len()).map(|i| w != "estimate" && sd.as_ref().is_none_or(|sd| sd[i].is_nan())).collect();
                let sigma = sigma_of(w, mult, &y, sd.as_ref());
                parsed.push((oid.clone(), tree, names, y, sigma, rel));
            }
            let mut sel: Vec<String> = parsed.iter().flat_map(|p| p.2.iter().map(|n| ids[n].clone())).chain(["time".to_string()]).collect();
            sel.sort();
            sel.dedup();
            let obs = parsed.into_iter().map(|(id, tree, names, y, sigma, rel)| Obs {
                cols: names.iter().map(|n| sel.iter().position(|s| *s == ids[n]).unwrap()).collect(),
                mask: y.iter().map(|v| v.is_finite()).collect(), id, expr: tree, y, sigma, rel,
            }).collect();
            let dose = (e["kind"] == "dose").then(|| base_id(e["dose"].as_str().unwrap_or("")));
            exps.push(Exp { id: py_str(&e["id"]), cond, t: arr(&e["time"])?, obs, sel, dose });
        }
        // the objective the weights amount to: an estimated sigma, only true SDs, or relative weights
        let objective = if estimate { "gauss_nll" } else if exps.iter().all(|e: &Exp| e.obs.iter().all(|o| !o.rel.contains(&true))) { "wlsq" } else { "sse" }.to_string();
        Ok(Problem { source: source.into(), objective, fixed, ids: pids, log, lo, hi, theta0, exps, cond_defaults, cpars, pool: Mutex::new(vec![rr]) })
    }

    pub fn to_x(&self, theta: &[f64]) -> Vec<f64> { theta.iter().zip(&self.log).map(|(t, &l)| if l { 10f64.powf(*t) } else { *t }).collect() }

    fn with_rr<T>(&self, f: impl FnOnce(&mut RoadRunner) -> Result<T, String>) -> Result<T, String> {
        let rr = self.pool.lock().unwrap().pop();
        let mut rr = match rr { Some(r) => r, None => hwacha_engine::load(&self.source).map_err(|e| e.message)? };
        let out = f(&mut rr);
        self.pool.lock().unwrap().push(rr);
        out
    }

    /// Observables of one experiment at `times` (default: data times). Err on any failure.
    fn simulate(&self, theta: &[f64], e: &Exp, times: Option<&[f64]>) -> Result<Vec<Vec<f64>>, String> {
        let t = times.unwrap_or(&e.t);
        let rows = self.with_rr(|rr| {
            for (k, v) in &self.cond_defaults { rr.set_value(k, *v)?; } // resetAll keeps earlier init(...) overrides
            rr.reset_all()?;
            let x = self.to_x(theta);
            for (k, v) in &e.cond {
                rr.set_value(k, match v { Cv::Num(v) => *v, Cv::Par(p) => x[self.ids.iter().position(|i| i == p).ok_or(format!("{p} is not a fitted parameter"))?] })?;
            }
            for (k, v) in &self.fixed { rr.set_value(k, *v)?; }
            for (k, v) in self.ids.iter().zip(x.iter()).filter(|(k, _)| !self.cpars.contains(k)) { rr.set_value(k, *v)?; }
            rr.set_selections(&e.sel)?;
            let pre = t[0] != 0.0; // always integrate from t = 0
            rr.times = Some(if pre { std::iter::once(0.0).chain(t.iter().copied()).collect() } else { t.to_vec() });
            let m = rr.simulate()?;
            if m.nr != t.len() + pre as usize { return Err(format!("simulation returned {} rows for {} times", m.nr, t.len())); }
            Ok((pre as usize..m.nr).map(|i| m.data[i * m.nc..(i + 1) * m.nc].to_vec()).collect::<Vec<_>>())
        }).map_err(|m| format!("RuntimeError: {m}"))?;
        e.obs.iter().map(|o| {
            let v: Vec<f64> = rows.iter().map(|r| expr::eval(&o.expr, &o.cols.iter().map(|&c| r[c]).collect::<Vec<_>>())).collect();
            if v.iter().all(|x| x.is_finite()) { Ok(v) } else { Err(format!("FloatingPointError: observable {} is not finite", o.id)) }
        }).collect()
    }

    fn raw_many(&self, thetas: &[Vec<f64>]) -> Vec<Raw> {
        thetas.par_iter().map(|th| {
            let mut raw = Raw { r: vec![] };
            for e in &self.exps {
                // dose response: steady states come from the engine (nitro::map starts their sigmas from the data)
                if e.dose.is_some() { raw.r.extend(e.obs.iter().map(|_| vec![])); continue; }
                match self.simulate(th, e, None) {
                    Ok(sim) => for (o, s) in e.obs.iter().zip(sim) { raw.r.push((0..s.len()).filter(|&i| o.mask[i]).map(|i| s[i] - o.y[i]).collect()); },
                    Err(_) => for o in &e.obs { raw.r.push(vec![PENALTY; o.mask.iter().filter(|m| **m).count()]); },
                }
            }
            raw
        }).collect()
    }

    fn obs_list(&self) -> impl Iterator<Item = &Obs> { self.exps.iter().flat_map(|e| &e.obs) }
}

// ---------------------------------------------------------------- optimizers on the problem

fn sample(prob: &Problem, k: usize, sampler: &str, seed: u64) -> Vec<Vec<f64>> {
    let d = prob.ids.len();
    let mut rng = opt::Rng::new(seed);
    let u = match sampler {
        "sobol" => opt::sobol(k, d, &mut rng),
        "random" => (0..k).map(|_| (0..d).map(|_| rng.uniform()).collect()).collect(),
        _ => opt::lhs(k, d, &mut rng),
    };
    u.into_iter().map(|u| (0..d).map(|j| prob.lo[j] + u[j] * (prob.hi[j] - prob.lo[j])).collect()).collect()
}

/// Fit a validated problem on the engine's fitting core. Returns the calib.fit result without `antimony`.
pub fn run_fit(problem: &Value, source: &str, rr: RoadRunner, ctx: Option<&Ctx>) -> Result<Value, String> {
    let t0 = Instant::now();
    let prob = Problem::new(problem, source, rr)?;
    let method = problem["method"].as_str().unwrap_or("trf");
    let opt_ = &problem["options"];
    let asked = opt_["local"].as_str().filter(|s| !s.is_empty()).unwrap_or(if prob.objective == "gauss_nll" { "lbfgsb" } else { "trf" }).to_string();
    let nosd = prob.obs_list().any(|o| o.sigma.is_none());
    let local_m = if prob.objective == "gauss_nll" && nosd && (asked == "trf" || asked == "lm") { "lbfgsb".to_string() } else { asked.clone() };
    let local_m = local_m.as_str();
    let replaced = if local_m != asked && ["multistart", "hybrid", "ultra"].contains(&method) {
        format!("; local {asked} replaced by lbfgsb (gauss_nll with unknown sd is not a sum of squares)")
    } else { String::new() };
    if !matches!(local_m, "trf" | "lbfgsb" | "lm") && matches!(method, "hybrid" | "ultra") {
        return Err(format!("{method}'s local stage must be trf, lbfgsb or lm"));
    }
    let mp = nitro::map(&prob, source).map_err(|e| format!("the engine's fitting core cannot express this problem: {e}"))?;
    let mut r = nitro::run(&prob, &mp, method, local_m, opt_, ctx, t0)?;
    r["message"] = json!(format!("{}{replaced}", r["message"].as_str().unwrap_or("")));
    Ok(r)
}

// ---------------------------------------------------------------- antimony substitution

/// Replace top-level `id = value` assignments (not `:=` rules, not inside comments) with new values;
/// append missing ones before the final `end` (or at the end of a flat model).
pub fn substitute_antimony(src: &str, values: &[(String, f64)]) -> String {
    use hwacha_engine::text::{main_end, mask, with_unit};
    let (mut out, mut add) = (src.to_string(), vec![]);
    for (k, v) in values {
        let re = regex::Regex::new(&format!(
            r"(?m)(?:^|;)\s*(?:(?:const|var|species|compartment|formula|substanceOnly)\s+)*{}\s*=([^=;\n][^;\n]*)", regex::escape(k))).unwrap();
        let v = fmt_g(*v, 10);
        let code = mask(&out);
        let hits: Vec<(usize, usize)> = re.captures_iter(&code).map(|c| {
            let m = c.get(1).unwrap();
            let mut depth = 0; // `species A = 1, B = 2`: the value ends at the comma
            let len = m.as_str().find(|c| { depth += (c == '(') as i32 - (c == ')') as i32; c == ',' && depth == 0 }).unwrap_or(m.len());
            (m.start(), m.start() + code[m.start()..][..len].trim_end().len())
        }).collect();
        if hits.is_empty() { add.push(format!("{k} = {v};  // fitted")) }
        for (s, e) in hits.into_iter().rev() { out.replace_range(s..e, &format!(" {}", with_unit(&out[s..e], &v))) }
    }
    if add.is_empty() { return out }
    match main_end(&mask(&out)) {
        Some(e) => {
            let at = out[..e].trim_end_matches([' ', '\t']).len();
            let nl = if out[..at].ends_with('\n') { "" } else { "\n" };
            out.insert_str(at, &format!("{nl}{}", add.iter().map(|a| format!("  {a}\n")).collect::<String>()));
        }
        None => out = format!("{out}\n{}", add.join("\n")),
    }
    out
}

// ---------------------------------------------------------------- handlers

fn problem_of(payload: &Value) -> Result<&Value, Error> {
    payload.get("problem").filter(|p| p.is_object()).ok_or_else(|| Error::value("payload.problem must be an object"))
}

fn h_validate(ctx: &Ctx, payload: &Value) -> Result<Value, Error> {
    let (errors, warnings) = validate_problem(problem_of(payload)?, &mut ctx.fresh_model()?);
    Ok(json!({"ok": errors.is_empty(), "errors": errors, "warnings": warnings}))
}

pub fn suggest_parameters(rr: &mut RoadRunner) -> Result<Vec<Value>, String> {
    let mut rules = hwacha_engine::assignment_rule_ids(rr);
    rules.extend(rr.rate_rule_ids());
    let mut out = vec![];
    for pid in rr.global_parameter_ids() {
        if rules.contains(&pid) { continue; }
        let v = rr.get_value(&pid)?;
        let g4 = |x: f64| fmt_g(x, 4).parse::<f64>().unwrap(); // rounded: 0.0035, not 0.0034999999
        out.push(if v > 0.0 {
            json!({"id": pid, "value": v, "lower": g4(v / 100.0), "upper": g4(v * 100.0), "scale": "log10", "fit": true, "boundSource": "heuristic"})
        } else { // zero or negative: log scale impossible, a sign-preserving linear box is only a guess
            let w = if v == 0.0 { 1.0 } else { v.abs() * 10.0 };
            json!({"id": pid, "value": v, "lower": v.min(0.0) - if v < 0.0 { w } else { 0.0 }, "upper": v.max(0.0) + if v == 0.0 { w } else { 0.0 },
                   "scale": "lin", "fit": false, "boundSource": "heuristic"})
        });
    }
    Ok(out)
}

fn h_suggest(ctx: &Ctx, _: &Value) -> Result<Value, Error> {
    Ok(json!({"parameters": suggest_parameters(&mut ctx.fresh_model()?)?,
              "note": "Bounds are heuristic (value/100 .. value*100 on log10); replace with prior knowledge where you have it."}))
}

fn h_fit(ctx: &Ctx, payload: &Value) -> Result<Value, Error> {
    let problem = problem_of(payload)?;
    let src = ctx.source().unwrap_or_default(); // snapshot the text with the model
    let mut rr = hwacha_engine::load(&src)?;
    let (errors, _) = validate_problem(problem, &mut rr);
    if !errors.is_empty() { return Err(Error::value(format!("invalid calibration problem: {}", errors.join("; ")))); }
    let mids = model_ids(&rr);
    let mut res = run_fit(problem, &src, rr, Some(ctx))?;
    if res["status"] == "cancelled" { res["cancelled"] = json!(true); }
    let est: Vec<(String, f64)> = res["parameters"].as_array().unwrap().iter().map(|p| (p["id"].as_str().unwrap().to_string(), p["estimate"].as_f64().unwrap()))
        .filter(|(id, _)| mids.contains_key(id)).collect(); // condition parameters are not model values
    res["antimony"] = json!(substitute_antimony(&src, &est));
    Ok(res)
}

/// The compiled and engine problems with the fitted parameters at `payload.estimate` (model units).
fn at_estimate(ctx: &Ctx, payload: &Value) -> Result<(Problem, nitro::Mapped), Error> {
    let mut problem = problem_of(payload)?.clone();
    let est = payload.get("estimate").filter(|e| e.is_object()).ok_or_else(|| Error::value("payload.estimate must be an object"))?;
    for p in problem["parameters"].as_array_mut().into_iter().flatten() {
        if let Some(v) = p["id"].as_str().and_then(|id| est.get(id)).filter(|v| v.is_number()) { p["value"] = v.clone(); }
    }
    let src = ctx.source().unwrap_or_default();
    let mut rr = hwacha_engine::load(&src)?;
    let (errors, _) = validate_problem(&problem, &mut rr);
    if !errors.is_empty() { return Err(Error::value(format!("invalid calibration problem: {}", errors.join("; ")))); }
    let prob = Problem::new(&problem, &src, rr)?;
    let mp = nitro::map(&prob, &src).map_err(|e| format!("the engine's fitting core cannot express this problem: {e}"))?;
    Ok((prob, mp))
}

fn h_profile(ctx: &Ctx, payload: &Value) -> Result<Value, Error> {
    let (prob, mp) = at_estimate(ctx, payload)?;
    Ok(nitro::profile(&prob, &mp, payload, ctx)?)
}

fn h_bootstrap(ctx: &Ctx, payload: &Value) -> Result<Value, Error> {
    let (prob, mp) = at_estimate(ctx, payload)?;
    Ok(nitro::bootstrap(&prob, &mp, payload, ctx)?)
}

// ---------------------------------------------------------------- calib.script

/// Python repr() of a str: printable characters kept, quote chosen as CPython does.
pub fn py_repr_full(s: &str) -> String {
    let q = if s.contains('\'') && !s.contains('"') { '"' } else { '\'' };
    let mut o = String::from(q);
    for c in s.chars() {
        match c {
            '\\' => o += "\\\\",
            '\n' => o += "\\n",
            '\r' => o += "\\r",
            '\t' => o += "\\t",
            c if c == q => { o.push('\\'); o.push(c); }
            c if (c as u32) < 0x20 || c as u32 == 0x7f => o += &format!("\\x{:02x}", c as u32),
            c if (0x80..0xa0).contains(&(c as u32)) || c == '\u{ad}' => o += &format!("\\x{:02x}", c as u32),
            c if matches!(c as u32, 0x2028 | 0x2029 | 0x200b..=0x200f | 0xfeff) => o += &format!("\\u{:04x}", c as u32),
            c => o.push(c),
        }
    }
    o.push(q);
    o
}

/// Python json.dumps(v) with its defaults (", " / ": " separators, ensure_ascii, float repr).
pub fn py_json(v: &Value) -> String {
    match v {
        Value::Null => "null".into(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) if n.is_f64() => { let x = n.as_f64().unwrap(); if x.is_finite() { py_float(x) } else { fmt_g(x, 6) } }
        Value::Number(n) => n.to_string(),
        Value::String(s) => {
            let mut o = String::from('"');
            for c in s.chars() {
                match c {
                    '"' => o += "\\\"", '\\' => o += "\\\\", '\n' => o += "\\n", '\r' => o += "\\r", '\t' => o += "\\t",
                    '\u{8}' => o += "\\b", '\u{c}' => o += "\\f",
                    c if (c as u32) < 0x20 || (c as u32) > 0x7e => { let mut b = [0u16; 2]; for u in c.encode_utf16(&mut b) { o += &format!("\\u{:04x}", u); } }
                    c => o.push(c),
                }
            }
            o + "\""
        }
        Value::Array(a) => format!("[{}]", a.iter().map(py_json).collect::<Vec<_>>().join(", ")),
        Value::Object(m) => format!("{{{}}}", m.iter().map(|(k, v)| format!("{}: {}", py_json(&json!(k)), py_json(v))).collect::<Vec<_>>().join(", ")),
    }
}

/// The text calib.script returned in Python: header, server/features/calibration.py verbatim (frozen
/// copy in src/calibration.py), and a __main__ block with the model and the problem.
pub fn python_script(antimony: &str, problem: &Value) -> String {
    let main = include_str!("script_main.py").replace("{{", "{").replace("}}", "}")
        .replace("{antimony!r}", &py_repr_full(antimony)).replace("{problem!r}", &py_repr_full(&py_json(problem)));
    format!("#!/usr/bin/env python3\n# Standalone reproduction of an Hwacha calibration run.\n# Needs: numpy, scipy, tellurium_nitro. Run: python3 this_file.py\n{}{main}",
            include_str!("calibration.py"))
}

fn h_import_petab(_: &Ctx, payload: &Value) -> Result<Value, Error> {
    nitro::import_petab(payload["path"].as_str().ok_or_else(|| Error::value("payload.path must be the PEtab YAML file"))?).map_err(Error::value)
}

fn h_script(ctx: &Ctx, payload: &Value) -> Result<Value, Error> {
    let problem = problem_of(payload)?;
    let m = problem["method"].as_str().unwrap_or("");
    if m == "pso" || m == "shade" { return Err(Error::value(format!("the Python reproduction (scipy) has no {m}; export the JSON instead"))); }
    if problem["experiments"].as_array().is_some_and(|a| a.iter().any(|e| e["kind"] == "dose")) {
        return Err(Error::value("the Python script cannot express dose-response data"));
    }
    if !cond_pars(problem).is_empty() { return Err(Error::value("the Python script cannot express estimated conditions")); }
    // the script reads only `objective`: sse (sigma 1, sd ignored), wlsq (the sd) or gauss_nll (the sd, else estimated)
    let py = match problem["objective"].as_str() { Some("wlsq") => "imported", Some("gauss_nll") => "estimate", _ => "uniform" };
    let sd = |e: &Value| obj(&e["observables"]).iter().any(|(_, o)| o.get("sd").is_some_and(|s| !s.is_null()));
    if problem["experiments"].as_array().map_or(&[][..], |a| a).iter().any(|e| weighting(problem, e) != py || multiplier(e) != 1.0 || (py == "uniform" && sd(e) && !ignores_sd(problem, e))) {
        return Err(Error::value("the Python script cannot express relative weighting"));
    }
    Ok(json!({"python": python_script(&ctx.source().unwrap_or_default(), problem_of(payload)?)}))
}
