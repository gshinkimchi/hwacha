//! calib.fit on the engine's fitting core (`roadrunner_nitro::fit`): exact forward sensitivities, its trust-region
//! reflective least squares, Levenberg-Marquardt, Nelder-Mead, L-BFGS-B, DE / PSO / SHADE, Latin hypercube, Fisher
//! intervals, information criteria, residual table and simulated measurements. `map` turns a compiled Hwacha problem
//! into the engine's `Problem`; what the engine cannot express comes back as Err with the reason, and the fit fails
//! with it (docs/CALIBRATION.md, "Engine fitting core").
//!
//! The local and multistart loops call the engine's optimizers directly with their `cancel` hooks rather than
//! `fit::fit`, whose progress callback fires only when a whole start ends (one long local fit could not be
//! stopped). ponytail: drop `Run`'s Lsq / Nll / Scalar wrappers and the loops for `fit::fit` once its callback fires per
//! evaluation (engine PR #5).
use super::{base_id, Cv, expr::Expr, fmt_g, sample, Problem as Old, COND_MAX, DOSE_POINTS, FINE_POINTS};
use hwacha_engine::roadrunner_nitro::fit::{
    self, fisher, BootstrapOptions, End, Kind, ProfileOptions, Replicate,
    global::{minimize, Cost, Global, GlobalOptions},
    lbfgsb::{lbfgsb, LbfgsbOptions, LbfgsbStatus, Objective},
    lm::lm,
    nm::{nelder_mead, NmOptions},
    optimize::{information_criteria, latin_hypercube, normal_quantile},
    trf::{trf, Residuals, Status, TrfOptions},
    Measurement, Noise, ObservableDef, ParamDef, ProblemDef, Scale, Value as V,
};
use hwacha_engine::{serde_json::{json, Map, Value}, Ctx};
use rayon::prelude::*;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::Mutex;
use std::time::Instant;

pub struct Mapped {
    def: ProblemDef,
    p: fit::Problem,
    /// measurement k -> (experiment, observable, time index)
    at: Vec<(usize, usize, usize)>,
    /// observables whose sigma is estimated: (experiment, observable, free index)
    sigma: Vec<(usize, usize, usize)>,
    /// measurement k has a relative sigma (rescaled by `noise_scale`), not an imported sd or an estimated one
    rel: Vec<bool>,
    /// start: the fitted model parameters on their scales, then each estimated sigma (log10)
    x0: Vec<f64>,
    /// dose-response rows: (engine condition, "<exp>: no steady state at <dose> = <value>")
    ss: Vec<(String, String)>,
}

/// The engine condition of dose-response row `i` (or of plot point `i` with `what` = "curve").
fn dose_cond(e: &str, what: &str, i: usize) -> String { format!("{e}__{what}{i}") }

/// An experiment's conditions in the engine's terms: a number, or a fitted condition parameter.
fn conds(cond: &[(String, Cv)]) -> Vec<(String, V)> {
    cond.iter().map(|(k, v)| (base_id(k), match v { Cv::Num(x) => V::Num(*x), Cv::Par(p) => V::Par(p.clone()) })).collect()
}

/// An experiment's conditions with its dose set to `v`.
fn with_dose(cond: &[(String, Cv)], dose: &str, v: f64) -> Vec<(String, V)> {
    conds(cond).into_iter().chain([(dose.to_string(), V::Num(v))]).collect()
}

/// Hwacha's observable expression in the engine's formula syntax (`**` -> `^`, Python's `log` is `ln`).
fn formula(e: &Expr, names: &[String]) -> String {
    match e {
        Expr::Num(v) => format!("{v}"),
        Expr::Var(i) => names[*i].clone(),
        Expr::Neg(a) => format!("(-{})", formula(a, names)),
        Expr::Bin(o, a, b) => format!("({}{}{})", formula(a, names), *o as char, formula(b, names)),
        Expr::Call(f, a) => format!("{}({})", if *f == "log" { "ln" } else { f }, a.iter().map(|x| formula(x, names)).collect::<Vec<_>>().join(",")),
    }
}

/// The engine problem of a compiled Hwacha problem, or why it cannot be expressed.
pub fn map(old: &Old, source: &str) -> Result<Mapped, String> {
    let loaded = antimony::parse(source);
    if loaded.has_errors() { return Err(loaded.diagnostics.to_string()); }
    let sbml = antimony::sbml::write_sbml(&loaded.document);
    // a species with only substance units is its amount on the engine: Hwacha's [S] (concentration) is S / its compartment.
    // Conditions and doses would set the amount, so those stay refused on such species.
    let (_, info) = hwacha_engine::roadrunner_nitro::sbml::from_sbml(&sbml).map_err(|e| e.to_string())?;
    let conc = |s: &str| match s.strip_prefix('[').and_then(|x| x.strip_suffix(']')) {
        Some(id) if info.hosu.contains(id) => format!("({id}/{})", info.comp_of[id]),
        Some(id) => id.to_string(),
        None => s.to_string(),
    };
    for e in &old.exps {
        if let Some(k) = e.cond.iter().map(|c| base_id(&c.0)).chain(e.dose.clone()).find(|k| info.hosu.contains(k)) {
            return Err(format!("{}: {k} has only substance units; a condition or dose on it would set its amount, not its concentration", e.id));
        }
    }
    let (x, lb, ub) = (old.to_x(&old.theta0), old.to_x(&old.lo), old.to_x(&old.hi));
    let mut params: Vec<ParamDef> = old.ids.iter().enumerate().map(|(j, id)| ParamDef {
        id: id.clone(), scale: if old.log[j] { Scale::Log10 } else { Scale::Lin }, lb: lb[j], ub: ub[j], nominal: x[j], estimate: true, prior: None,
    }).collect();
    params.extend(old.fixed.iter().map(|(id, v)| ParamDef { id: id.clone(), scale: Scale::Lin, lb: f64::NAN, ub: f64::NAN, nominal: *v, estimate: false, prior: None }));
    // a dose-response row is its own condition (the experiment's, dose set), measured at steady state (time inf)
    let (mut conditions, mut ss) = (vec![], vec![]);
    for e in &old.exps {
        match &e.dose {
            None => conditions.push((e.id.clone(), conds(&e.cond))),
            Some(d) => for (i, v) in e.t.iter().enumerate() {
                conditions.push((dose_cond(&e.id, "dose", i), with_dose(&e.cond, d, *v)));
                ss.push((dose_cond(&e.id, "dose", i), format!("{}: no steady state at {d} = {}", e.id, fmt_g(*v, 6))));
            },
        }
    }
    // an estimated sigma starts at the residual RMS at the start values, within [1e-8, 10] x the data's largest |value|
    let raw = old.raw_many(&[old.theta0.clone()]).remove(0);
    let (mut observables, mut measurements, mut at, mut sigma, mut rel, mut x0) = (vec![], vec![], vec![], vec![], vec![], old.theta0.clone());
    let mut k = 0;
    for (ei, e) in old.exps.iter().enumerate() {
        for (oi, o) in e.obs.iter().enumerate() {
            let id = format!("o{ei}_{oi}");
            let names: Vec<String> = o.cols.iter().map(|&c| conc(&e.sel[c])).collect();
            let est = o.sigma.is_none();
            let sid = format!("hwacha_sigma_{id}");
            if est {
                let scale = o.y.iter().filter(|v| v.is_finite()).fold(0.0, |a: f64, v| a.max(v.abs()));
                let scale = if scale > 0.0 { scale } else { 1.0 };
                let r = Some(&raw.r[k]).filter(|r| !r.is_empty());
                let s0 = r.map(|r| (r.iter().map(|v| v * v).sum::<f64>() / r.len() as f64).sqrt()).filter(|s| s.is_finite() && *s > 0.0).unwrap_or(0.1 * scale);
                let (lo, hi) = (1e-8 * scale, 10.0 * scale);
                sigma.push((ei, oi, x0.len()));
                x0.push(s0.clamp(lo, hi).log10());
                params.push(ParamDef { id: sid.clone(), scale: Scale::Log10, lb: lo, ub: hi, nominal: s0.clamp(lo, hi), estimate: true, prior: None });
            }
            k += 1;
            observables.push(ObservableDef { id: id.clone(), formula: formula(&o.expr, &names), noise_formula: format!("noiseParameter1_{id}"), noise: Noise::Normal, transform: Scale::Lin });
            for i in (0..o.y.len()).filter(|&i| o.mask[i]) {
                let noise_parameters = vec![match &o.sigma { Some(s) => V::Num(s[i]), None => V::Par(sid.clone()) }];
                let (condition, time) = if e.dose.is_some() { (dose_cond(&e.id, "dose", i), f64::INFINITY) } else { (e.id.clone(), e.t[i]) };
                measurements.push(Measurement { condition, observable: id.clone(), time, value: o.y[i], noise_parameters, ..Default::default() });
                at.push((ei, oi, i));
                rel.push(o.rel[i]);
            }
        }
    }
    let def = ProblemDef { sbml, params, conditions, observables, measurements, start_times: vec![] };
    let p = fit::Problem::new(def.clone())?;
    Ok(Mapped { def, p, at, sigma, rel, x0, ss })
}

/// The noise scale sqrt(weighted SSR / (N - k)) over the relative measurements only, at `theta` (all free
/// parameters, estimated sigmas included), k the fitted model parameters; 1 when N <= k (no relative measurement
/// included). Relative sigmas are multiplied by it before `fisher`.
pub fn noise_scale(prob: &Mapped, theta: &[f64]) -> f64 {
    let (n, k) = (prob.rel.iter().filter(|r| **r).count(), prob.x0.len() - prob.sigma.len());
    if n <= k { return 1.0; }
    prob.p.residual_table(theta).map_or(f64::NAN, |t| {
        (t.iter().zip(&prob.rel).filter(|(_, r)| **r).map(|(r, _)| r[4] * r[4]).sum::<f64>() / (n - k) as f64).sqrt()
    })
}

/// The engine problem with every relative sigma multiplied by `scale` (imported sds kept).
fn rescaled(mp: &Mapped, scale: f64) -> ProblemDef {
    let mut def = mp.def.clone();
    for (m, _) in def.measurements.iter_mut().zip(&mp.rel).filter(|(_, r)| **r) {
        if let Some(V::Num(s)) = m.noise_parameters.first_mut() { *s *= scale; }
    }
    def
}

/// The problem for profiles and bootstraps at the start values (the estimate): relative sigmas rescaled by the
/// noise scale there; estimated sigmas stay free (re-fitted with the others), starting at the residual RMS.
fn at_estimate(mp: &Mapped) -> Result<fit::Problem, String> {
    let scale = noise_scale(mp, &mp.x0);
    if !scale.is_finite() { return Err("simulations fail at the estimate".into()); }
    fit::Problem::new(rescaled(mp, scale))
}

/// Free parameter k on its scale -> model units.
fn unscale(old: &Old, k: usize, v: f64) -> f64 { if old.log[k] { 10f64.powf(v) } else { v } }

fn end(e: End) -> &'static str {
    match e { End::Threshold => "threshold", End::Bound => "bound", End::MaxPoints => "maxPoints", End::Failed => "failed", End::Cancelled => "cancelled" }
}

/// calib.profile: one engine profile per parameter from the estimate (mp's start), each streamed as progress
/// `partial`. Values in model units; objective the engine's nllh.
pub fn profile(old: &Old, mp: &Mapped, o: &Value, ctx: &Ctx) -> Result<Value, String> {
    let p = at_estimate(mp)?;
    let ks: Vec<usize> = match o["params"].as_array() {
        Some(a) => a.iter().map(|id| old.ids.iter().position(|x| Some(x.as_str()) == id.as_str()).ok_or(format!("{id} is not a fitted parameter"))).collect::<Result<_, _>>()?,
        None => (0..old.ids.len()).collect(),
    };
    let level = o["level"].as_f64().unwrap_or(0.95);
    let f_opt = p.evaluate(&mp.x0, false, false)?.nllh;
    let z = normal_quantile(0.5 + level / 2.0);
    let cancel = |_: usize, _: usize, _: f64| ctx.cancelled();
    let (mut params, mut better) = (vec![], None::<(f64, Vec<f64>)>);
    for (q, &k) in ks.iter().enumerate() {
        if ctx.cancelled() { break; }
        ctx.progress(json!({"done": q, "total": ks.len(), "param": old.ids[k], "threshold": 0.5 * z * z, "fOpt": f_opt}));
        let r = fit::profile(&p, &mp.x0, &ProfileOptions { level, params: vec![k], ..Default::default() }, Some(&cancel))?;
        if let Some(b) = r.better.filter(|b| better.as_ref().is_none_or(|c| b.0 < c.0)) { better = Some(b); }
        let pp = &r.params[0];
        if pp.end_lower == End::Cancelled || pp.end_upper == End::Cancelled { break; }
        let v = |x: Option<f64>| x.map(|x| unscale(old, k, x));
        let entry = json!({"id": old.ids[k], "points": pp.points.iter().map(|t| [unscale(old, k, t.value), t.nllh]).collect::<Vec<_>>(),
                           "lower": v(pp.lower), "upper": v(pp.upper), "endLower": end(pp.end_lower), "endUpper": end(pp.end_upper),
                           "identifiable": pp.identifiable()});
        ctx.progress(json!({"done": q + 1, "total": ks.len(), "param": old.ids[k], "threshold": 0.5 * z * z, "fOpt": f_opt, "partial": entry}));
        params.push(entry);
    }
    let mut out = json!({"status": if ctx.cancelled() { "cancelled" } else { "done" }, "threshold": 0.5 * z * z, "fOpt": f_opt, "params": params});
    if let Some((f, x)) = better {
        let e: Map<String, Value> = old.ids.iter().enumerate().map(|(k, id)| (id.clone(), json!(unscale(old, k, x[k])))).collect();
        out["better"] = json!({"objective": f, "estimate": e});
    }
    Ok(out)
}

/// calib.bootstrap: engine replicates from the estimate (default 200 nonparametric), percentile intervals and the
/// replicates' estimates in model units.
pub fn bootstrap(old: &Old, mp: &Mapped, o: &Value, ctx: &Ctx) -> Result<Value, String> {
    let p = at_estimate(mp)?;
    let opts = BootstrapOptions { kind: Kind::parse(o["kind"].as_str().unwrap_or("nonparametric"))?, n: o["n"].as_u64().unwrap_or(200) as usize,
                                  seed: o["seed"].as_u64().unwrap_or(0), level: o["level"].as_f64().unwrap_or(0.95), ..Default::default() };
    let cb = |done: usize, total: usize, _: f64| { ctx.progress(json!({"done": done, "total": total})); ctx.cancelled() };
    let b = fit::bootstrap(&p, &mp.x0, &opts, Some(&cb))?;
    // the replicates the engine's intervals use (ended at a minimum)
    let ok: Vec<&Replicate> = b.replicates.iter().filter(|r| !matches!(r.status, Status::Failed | Status::MaxEval | Status::Cancelled) && r.nllh.is_finite()).collect();
    let params: Vec<Value> = old.ids.iter().enumerate().map(|(k, id)| {
        let u = |v: f64| if v.is_finite() { json!(unscale(old, k, v)) } else { Value::Null };
        json!({"id": id, "lower": u(b.lower[k]), "upper": u(b.upper[k]), "median": u(b.median[k]),
               "values": ok.iter().map(|r| unscale(old, k, r.x[k])).collect::<Vec<_>>()})
    }).collect();
    let n_failed = b.replicates.iter().filter(|r| r.status != Status::Cancelled).count() - ok.len();
    Ok(json!({"status": if ctx.cancelled() { "cancelled" } else { "done" }, "params": params, "nFailed": n_failed}))
}

/// Evaluation counters, progress frames and cancel for the engine's optimizers.
/// `tol`: options.tol, the local methods' ftol and xtol (none: the engine's defaults).
struct Run<'a> { p: &'a fit::Problem, ctx: Option<&'a Ctx>, gauss: bool, tol: Option<f64>, c0: f64, evals: AtomicUsize, fails: AtomicUsize, best: Mutex<(f64, Instant)> }

impl Run<'_> {
    /// Hwacha's cost from the engine's objective: sse and wlsq are 2 (nllh - constant) = weighted SSR, gauss_nll is nllh.
    fn h(&self, nllh: f64) -> f64 { if self.gauss { nllh } else { 2.0 * (nllh - self.c0) } }
    fn eval(&self, x: &[f64], grad: bool, res: bool) -> Option<fit::Eval> {
        self.evals.fetch_add(1, Relaxed);
        self.p.evaluate(x, grad, res).map_err(|_| self.fails.fetch_add(1, Relaxed)).ok()
    }
    fn cost(&self, x: &[f64]) -> f64 { self.p.evaluate(x, false, false).map_or(f64::INFINITY, |e| self.h(e.nllh)) }
    /// A progress frame (at most every 0.2 s); true when the user cancelled.
    fn tick(&self, cost: f64, start: Option<usize>) -> bool {
        let Some(ctx) = self.ctx else { return false };
        let mut b = self.best.lock().unwrap();
        b.0 = b.0.min(cost);
        if b.1.elapsed().as_secs_f64() > 0.2 {
            b.1 = Instant::now();
            let ev = self.evals.load(Relaxed);
            let mut m = json!({"iter": ev, "best": b.0, "evals": ev});
            if let Some(s) = start { m["start"] = json!(s); }
            ctx.progress(m);
        }
        ctx.cancelled()
    }
}

struct Lsq<'a>(&'a Run<'a>, Option<usize>);
impl Residuals for Lsq<'_> {
    fn res(&self, x: &[f64]) -> Option<Vec<f64>> { self.0.eval(x, false, true).map(|e| e.res) }
    fn res_jac(&self, x: &[f64]) -> Option<(Vec<f64>, Vec<f64>)> { self.0.eval(x, false, true).map(|e| (e.res, e.jac)) }
    fn cancel(&self, _: usize, cost: f64) -> bool { self.0.tick(2.0 * cost, self.1) }
}
struct Nll<'a>(&'a Run<'a>, Option<usize>);
impl Objective for Nll<'_> {
    fn eval(&self, x: &[f64]) -> Option<(f64, Vec<f64>)> { self.0.eval(x, true, false).map(|e| (e.nllh, e.grad)) }
    fn cancel(&self, _: usize, f: f64) -> bool { self.0.tick(self.0.h(f), self.1) }
}
struct Scalar<'a>(&'a Run<'a>, Option<usize>);
impl Cost for Scalar<'_> {
    fn f(&self, x: &[f64]) -> Option<f64> { self.0.eval(x, false, false).map(|e| e.nllh) }
    fn cancel(&self, _: usize, best: f64) -> bool { self.0.tick(self.0.h(best), self.1) }
}

fn status(s: Status) -> &'static str {
    if s.converged() { "converged" } else { match s { Status::MaxEval => "maxiter", Status::Cancelled => "cancelled", _ => "failed" } }
}

/// One engine local run (trf, lm, nelder or lbfgsb) -> (x, status, why it stopped, iterations).
fn local(run: &Run, m: &str, x0: &[f64], lb: &[f64], ub: &[f64], maxiter: Option<usize>, start: Option<usize>) -> (Vec<f64>, &'static str, &'static str, usize) {
    if m == "trf" || m == "lm" {
        let d = TrfOptions::default();
        let o = TrfOptions { max_nfev: maxiter.unwrap_or(0), ftol: run.tol.unwrap_or(d.ftol), xtol: run.tol.unwrap_or(d.xtol), ..d };
        let r = if m == "trf" { trf(&Lsq(run, start), x0, lb, ub, &o) } else { lm(&Lsq(run, start), x0, lb, ub, &o) };
        return (r.x, status(r.status), r.status.message(), r.nit);
    }
    if m == "nelder" {
        let d = NmOptions::default();
        let o = NmOptions { max_nfev: maxiter.unwrap_or(0), ftol: run.tol.unwrap_or(d.ftol), xtol: run.tol.unwrap_or(d.xtol) };
        let r = nelder_mead(&Scalar(run, start), x0, lb, ub, &o);
        return (r.x, status(r.status), r.status.message(), r.nit);
    }
    // scipy's stopping rules, as Hwacha's lbfgsb always had (the engine's own defaults, ftol 1e-12 and gtol 1e-8,
    // end most fits on "no further decrease along the search direction" at the optimum)
    let o = LbfgsbOptions { ftol: 2.220446049250313e-9, gtol: 1e-5, max_iter: maxiter.unwrap_or(15000), max_fev: 15000, ..Default::default() };
    let r = lbfgsb(&Nll(run, start), x0, lb, ub, &o);
    let s = match r.status {
        LbfgsbStatus::Failed => Status::Failed, LbfgsbStatus::MaxIter | LbfgsbStatus::MaxEval => Status::MaxEval, LbfgsbStatus::Gtol => Status::Gtol,
        LbfgsbStatus::Ftol => Status::Ftol, LbfgsbStatus::LineSearch => Status::LineSearch, LbfgsbStatus::Cancelled => Status::Cancelled,
    };
    (r.x, status(s), s.message(), r.nit)
}

/// Fit on the engine. `local_m`: trf, lm, nelder or lbfgsb (multistart, hybrid, ultra).
pub fn run(old: &Old, mp: &Mapped, method: &str, local_m: &str, opts: &Value, ctx: Option<&Ctx>, t0: Instant) -> Result<Value, String> {
    let p = &mp.p;
    if let Err(m) = p.evaluate(&mp.x0, false, false) {
        if let Some((_, why)) = mp.ss.iter().find(|(c, _)| m.contains(&format!("no steady state in condition '{c}'"))) { return Err(why.clone()); }
    }
    let (lb, ub) = p.bounds();
    let seed = opts["seed"].as_f64().unwrap_or(0.0) as u64;
    let maxiter = opts["maxiter"].as_f64().filter(|m| *m != 0.0).map(|m| m as usize);
    // the constant of nllh = 0.5 |res|^2 + c0 (each fixed sigma)
    let c0 = mp.def.measurements.iter().map(|m| match m.noise_parameters.first() { Some(V::Num(s)) => s.ln(), _ => 0.0 }).sum::<f64>()
        + 0.5 * mp.at.len() as f64 * std::f64::consts::TAU.ln();
    let run = Run { p, ctx, gauss: old.objective == "gauss_nll", tol: opts["tol"].as_f64().filter(|t| *t > 0.0), c0, evals: AtomicUsize::new(0), fails: AtomicUsize::new(0),
                    best: Mutex::new((f64::INFINITY, Instant::now() - std::time::Duration::from_secs(1))) };
    let np = old.ids.len();
    let full = |th: &[f64]| th.iter().chain(&mp.x0[np..]).copied().collect::<Vec<f64>>();
    let mut starts: Vec<Value> = vec![];
    // iterations: of the run that returned x (global: generations; hybrid: generations + local iterations)
    let (x, mut st, mut message, iterations) = match method {
        "trf" | "lm" | "nelder" | "lbfgsb" => {
            let (x, st, why, it) = local(&run, method, &mp.x0, &lb, &ub, maxiter, None);
            starts.push(json!({"cost": run.cost(&x), "status": st}));
            (x, st, why.to_string(), it)
        }
        "multistart" => {
            let k = (opts["starts"].as_f64().filter(|s| *s != 0.0).unwrap_or(20.0) as usize).max(1);
            let sampler = opts["sampler"].as_str().unwrap_or("lhs");
            let mut pts = vec![old.theta0.clone()];
            if k > 1 { pts.extend(if sampler == "sobol" || sampler == "random" { sample(old, k - 1, sampler, seed) } else { latin_hypercube(k - 1, &old.lo, &old.hi, seed) }); }
            let res: Vec<_> = pts.par_iter().enumerate().map(|(i, t)| local(&run, local_m, &full(t), &lb, &ub, maxiter, Some(i))).collect();
            let costs: Vec<f64> = res.iter().map(|r| run.cost(&r.0)).collect();
            let b = (0..res.len()).fold(0, |b, i| if costs[i] < costs[b] { i } else { b });
            for ((t, r), c) in pts.iter().zip(&res).zip(&costs).filter(|((_, r), _)| r.1 != "cancelled") {
                starts.push(json!({"cost": c, "status": r.1, "start": t, "estimate": r.0[..np]}));
            }
            let same = costs.iter().filter(|c| (*c - costs[b]).abs() <= 1e-6 * costs[b].abs().max(1.0)).count();
            let sampled = if sampler == "sobol" || sampler == "random" { sampler } else { "Latin hypercube (engine)" };
            (res[b].0.clone(), res[b].1, format!("best of {} {local_m} starts ({same} reached the same cost; starts: {sampled}); global optimality not guaranteed", res.len()), res[b].3)
        }
        "ultra" => {
            // engine DE, k Sobol starts and the 5 best distinct candidates refined with the engine's local method
            let o = GlobalOptions { max_evals: Global::De.default_population(lb.len()) * maxiter.unwrap_or(1000), ..Default::default() };
            let gr = minimize(&Scalar(&run, None), Global::De, &lb, &ub, &[mp.x0.clone()], seed, &o)?;
            let mut cands: Vec<(Vec<f64>, f64, &'static str, String, usize)> = vec![(gr.x.clone(), run.h(gr.f), status(gr.status), "de".into(), gr.ngen)];
            let k = (opts["starts"].as_f64().filter(|s| *s != 0.0).unwrap_or(128.0) as usize).max(8);
            let pts = sample(old, k, "sobol", seed);
            let res: Vec<_> = pts.par_iter().enumerate().map(|(i, t)| local(&run, local_m, &full(t), &lb, &ub, maxiter, Some(i + 1))).collect();
            cands.extend(res.into_iter().map(|(x, st, _, it)| { let c = run.cost(&x); (x, c, st, "sobol".to_string(), it) }));
            let mut order: Vec<usize> = (0..cands.len()).collect();
            order.sort_by(|a, b| cands[*a].1.total_cmp(&cands[*b].1));
            let mut picked: Vec<usize> = vec![];
            for i in order {
                let dist = |q: usize| cands[i].0.iter().zip(&cands[q].0).map(|(a, b)| (a - b).powi(2)).sum::<f64>().sqrt();
                if picked.iter().all(|&q| dist(q) > 1e-3) { picked.push(i); }
                if picked.len() == 5 { break; }
            }
            let refined: Vec<_> = picked.par_iter().map(|&q| local(&run, local_m, &cands[q].0, &lb, &ub, maxiter, None)).collect();
            cands.extend(refined.into_iter().map(|(x, st, _, it)| { let c = run.cost(&x); (x, c, st, format!("refine {local_m}"), it) }));
            let b = (0..cands.len()).fold(0, |b, i| if cands[i].1 < cands[b].1 { i } else { b });
            let same = cands.iter().filter(|c| (c.1 - cands[b].1).abs() <= 1e-6 * cands[b].1.abs().max(1.0)).count();
            for c in cands.iter().filter(|c| c.2 != "cancelled") { starts.push(json!({"cost": c.1, "status": c.2, "stage": c.3, "estimate": c.0[..np]})); }
            (cands[b].0.clone(), cands[b].2, format!("ultra: differential evolution (engine) + {k} Sobol {local_m} starts, top {} refined; \
                best found by {} ({same} of {} candidates reached it); global optimality not guaranteed", picked.len(), cands[b].3, cands.len()), cands[b].4)
        }
        _ => { // de, pso, shade; hybrid = options.global (default de) then a local fit from its best member
            let g = Global::parse(if method == "hybrid" { opts["global"].as_str().unwrap_or("de") } else { method })?;
            let population = opts["population"].as_f64().filter(|n| *n >= 1.0).map_or(0, |n| n as usize);
            let members = if population > 0 { population } else { g.default_population(lb.len()) };
            let o = GlobalOptions { population, max_evals: members * maxiter.unwrap_or(1000), ..Default::default() };
            let gr = minimize(&Scalar(&run, None), g, &lb, &ub, &[mp.x0.clone()], seed, &o)?;
            let gst = status(gr.status);
            starts.push(json!({"cost": run.h(gr.f), "status": gst, "stage": g.name()}));
            let what = format!("{} ({}; {} generations, {} evaluations)", match g { Global::De => "differential evolution (engine DE/rand/1/bin)",
                Global::Pso => "particle swarm (engine SPSO-2011)", Global::Shade => "SHADE" }, gr.status.message(), gr.ngen, gr.nfev);
            if method == "hybrid" && gst != "cancelled" {
                let (x, st, why, it) = local(&run, local_m, &gr.x, &lb, &ub, maxiter, Some(1));
                starts.push(json!({"cost": run.cost(&x), "status": st, "stage": local_m}));
                (x, st, format!("{what} then {local_m}: {why}; global optimality not guaranteed"), gr.ngen + it)
            } else { (gr.x, gst, format!("{what}; stochastic global search; global optimality not guaranteed"), gr.ngen) }
        }
    };
    if ctx.is_some_and(|c| c.cancelled()) { (st, message) = ("cancelled", "cancelled; returning best parameters evaluated so far".into()); }
    let mut out = summarize(old, mp, &run, &x, st.to_string(), message, starts);
    out["runtimeSec"] = json!(t0.elapsed().as_secs_f64());
    out["iterations"] = json!(iterations);
    out["converged"] = json!(out["status"] == "converged");
    Ok(out)
}

fn summarize(old: &Old, mp: &Mapped, run: &Run, x: &[f64], mut status: String, mut message: String, starts: Vec<Value>) -> Value {
    let (p, np) = (&mp.p, old.ids.len());
    let ev = p.evaluate(x, false, false);
    let table = p.residual_table(x).ok();
    if (ev.is_err() || table.is_none()) && (status == "converged" || status == "maxiter") {
        status = "failed".into();
        message += "; simulations fail at the returned estimate, so it is not a valid fit";
    }
    let n = mp.at.len();
    let col = |c: usize| table.as_ref().map(|t| t.iter().map(|r| r[c] * r[c]).sum::<f64>());
    let (sse, wssr) = (col(3), col(4));
    let cost = if old.objective == "gauss_nll" { ev.as_ref().ok().map(|e| e.nllh) } else { wssr };
    let rmse = sse.filter(|_| n > 0).map(|s| (s / n as f64).sqrt());
    // log-likelihood the objective implies: relative weights (sse) estimate one pooled scale (one more parameter)
    let ll = match (old.objective.as_str(), wssr, &ev) {
        ("sse", Some(s), _) => Some(-0.5 * n as f64 * ((std::f64::consts::TAU * (s / n as f64).max(1e-300)).ln() + 1.0)),
        (_, _, Ok(e)) if old.objective != "sse" => Some(-e.nllh),
        _ => None,
    };
    let k = p.n_free() + (old.objective == "sse") as usize;
    let ic = ll.filter(|_| n > 0).map(|ll| information_criteria(ll, k, n));
    let num = |v: f64| if v.is_finite() { json!(v) } else { Value::Null };
    let sigmas: Vec<f64> = mp.sigma.iter().map(|s| 10f64.powf(x[s.2])).collect();

    // Fisher intervals on the model parameters: estimated sigmas fixed at their estimates, relative sigmas
    // multiplied by the noise scale (imported sds kept)
    let scale = noise_scale(mp, x);
    // each experiment's share on the intervals' footing: relative residuals over the noise scale, imported-sd and
    // estimated-sigma ones as they are
    let share = table.as_ref().map(|t| {
        let z2: Vec<f64> = t.iter().zip(&mp.rel).map(|(r, rel)| (r[4] / if *rel { scale } else { 1.0 }).powi(2)).collect();
        let tot: f64 = z2.iter().sum();
        let mut m = Map::new();
        for (ei, e) in old.exps.iter().enumerate() {
            let s: f64 = mp.at.iter().zip(&z2).filter(|(a, _)| a.0 == ei).map(|(_, z)| z).sum();
            m.insert(e.id.clone(), num(100.0 * s / tot));
        }
        m
    });
    let ci_p = if mp.sigma.is_empty() && scale == 1.0 { None } else {
        let mut def = rescaled(mp, scale);
        for ((_, _, f), s) in mp.sigma.iter().zip(&sigmas) { let r = &mut def.params[np + old.fixed.len() + (f - np)]; r.estimate = false; r.nominal = *s; }
        fit::Problem::new(def).ok()
    };
    let cp = ci_p.as_ref().unwrap_or(p);
    let th = &x[..np];
    let (mut cond, mut ci, mut why, mut fi) = (None, vec![Value::Null; np], None::<String>, None);
    match cp.evaluate(th, false, true) {
        Err(e) => why = Some(format!("the Jacobian could not be computed ({e})")),
        Ok(e) => {
            let jm = nalgebra::DMatrix::from_row_slice(e.res.len(), np, &e.jac);
            if !jm.iter().all(|v| v.is_finite()) { why = Some("the Jacobian is not finite".into()); }
            else {
                if jm.iter().all(|v| *v == 0.0) { why = Some("the Jacobian is zero (residuals do not change with any parameter)".into()); }
                let sv = (jm.transpose() * &jm).svd(false, false).singular_values;
                let c = sv.max() / sv.min();
                if c.is_finite() { cond = Some(c); } else { why = why.or(Some("J^T J is singular (condition number not finite)".into())); }
                // covariance and correlation whenever the Jacobian is finite; intervals only when well-conditioned
                let f = fisher(cp, th, 0.95);
                if c.is_finite() && c < COND_MAX && n > np {
                    match &f {
                        Ok(f) => for j in (0..np).filter(|&j| f.identifiable[j]) {
                            let h = f.upper[j] - th[j];
                            let (mut lo, mut hi) = (th.to_vec(), th.to_vec());
                            lo[j] -= h;
                            hi[j] += h;
                            ci[j] = json!([old.to_x(&lo)[j], old.to_x(&hi)[j]]);
                        },
                        Err(e) => why = Some(e.clone()),
                    }
                }
                fi = f.ok();
            }
        }
    }
    if table.is_none() { message += "; confidence intervals withheld: simulations failed at the estimate"; }
    else if let Some(c) = cond {
        if c >= COND_MAX { message += &format!("; confidence intervals withheld: J^T J is ill-conditioned (cond {} >= {}; parameters not locally identifiable)", fmt_g(c, 3), fmt_g(COND_MAX, 6)); }
        else if let Some(w) = &why { message += &format!("; confidence intervals withheld: {w}"); }
    } else { message += &format!("; confidence intervals withheld: {}", why.as_deref().unwrap_or("no condition number")); }

    let (xs, x0) = (old.to_x(th), old.to_x(&old.theta0));
    let params: Vec<Value> = old.ids.iter().enumerate().map(|(j, id)| {
        let span = old.hi[j] - old.lo[j];
        // standard error in model units: the delta method for log10 (value ln(10) sd_log10)
        let se = fi.as_ref().map_or(Value::Null, |f| num(if old.log[j] { xs[j] * std::f64::consts::LN_10 * f.sd[j] } else { f.sd[j] }));
        json!({"id": id, "estimate": xs[j], "initial": x0[j], "se": se, "ci95": ci[j], "identifiable": fi.as_ref().map(|f| f.identifiable[j]), "atBound": th[j] - old.lo[j] <= 1e-3 * span || old.hi[j] - th[j] <= 1e-3 * span})
    }).collect();
    let nums = |v: &[f64]| json!(v.iter().map(|v| num(*v)).collect::<Vec<_>>());

    // FMX statistics: ssr and the ssr AIC / AICc on weighted residuals, r2 and rmse on raw residuals, overall and per
    // observable. chi2 is a true chi-square: the imported-sd measurements only (relative and estimated sigmas are not
    // a known measurement error); null without any.
    let sd = |k: usize| !mp.rel[k] && matches!(mp.def.measurements[k].noise_parameters.first(), Some(V::Num(_)));
    let chi2 = table.as_ref().filter(|_| (0..n).any(sd)).map(|t| t.iter().enumerate().filter(|(k, _)| sd(*k)).map(|(_, r)| r[4] * r[4]).sum::<f64>());
    let r2_rmse = |rows: &[&[f64; 5]]| {
        let m = rows.len() as f64;
        let mean = rows.iter().map(|r| r[0]).sum::<f64>() / m;
        let (res, tot) = rows.iter().fold((0.0, 0.0), |(a, b), r| (a + r[3] * r[3], b + (r[0] - mean).powi(2)));
        json!({"r2": num(1.0 - res / tot), "rmse": num((res / m).sqrt())})
    };
    let (mut by_obs, mut r2) = (Map::new(), Value::Null);
    if let Some(t) = &table {
        r2 = r2_rmse(&t.iter().collect::<Vec<_>>())["r2"].take();
        for (ei, e) in old.exps.iter().enumerate() {
            let mut m = Map::new();
            for (oi, o) in e.obs.iter().enumerate() {
                m.insert(o.id.clone(), r2_rmse(&mp.at.iter().zip(t).filter(|(a, _)| a.0 == ei && a.1 == oi).map(|(_, r)| r).collect::<Vec<_>>()));
            }
            by_obs.insert(e.id.clone(), Value::Object(m));
        }
    }
    // N ln(SSR/N) + 2K is the AIC of the Gaussian log-likelihood -N/2 ln(SSR/N) (constants dropped), K = np + 1.
    // None for gauss_nll: the weighted SSR is N at the sigma estimates, so it would be 2K whatever the fit.
    let fmx = wssr.filter(|s| *s > 0.0 && n > 0 && old.objective != "gauss_nll").map(|s| information_criteria(-0.5 * n as f64 * (s / n as f64).ln(), np + 1, n));

    // trajectories: the observables on a fine grid, from the engine (sigma fixed, no objective)
    let mut tdef = mp.def.clone();
    for r in tdef.params.iter_mut().skip(np + old.fixed.len()) { r.estimate = false; r.nominal = 1.0; }
    for o in &mut tdef.observables { o.noise_formula = "1".into(); }
    tdef.measurements.clear();
    let mut grid_of = vec![];
    for (ei, e) in old.exps.iter().enumerate() {
        if let Some(d) = &e.dose {
            // the dose curve: steady states at DOSE_POINTS doses over the data's range, log-spaced when it spans >= 100x
            let (lo, hi) = e.t.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), v| (a.min(*v), b.max(*v)));
            let f = |i: usize| i as f64 / (DOSE_POINTS - 1) as f64;
            let g: Vec<f64> = (0..DOSE_POINTS).map(|i| if i == DOSE_POINTS - 1 { hi } else if lo > 0.0 && hi >= 100.0 * lo { lo * (hi / lo).powf(f(i)) } else { lo + (hi - lo) * f(i) }).collect();
            tdef.conditions.extend(g.iter().enumerate().map(|(i, v)| (dose_cond(&e.id, "curve", i), with_dose(&e.cond, d, *v))));
            for oi in 0..e.obs.len() {
                tdef.measurements.extend((0..g.len()).map(|i| Measurement { condition: dose_cond(&e.id, "curve", i), observable: format!("o{ei}_{oi}"), time: f64::INFINITY, ..Default::default() }));
            }
            grid_of.push(g);
            continue;
        }
        let tmax = *e.t.last().unwrap();
        let mut g: Vec<f64> = if tmax > 0.0 { (0..FINE_POINTS).map(|i| tmax * i as f64 / (FINE_POINTS - 1) as f64).chain(e.t.iter().copied()).collect() } else { e.t.clone() };
        g.sort_by(f64::total_cmp);
        g.dedup();
        for oi in 0..e.obs.len() {
            tdef.measurements.extend(g.iter().map(|&t| Measurement { condition: e.id.clone(), observable: format!("o{ei}_{oi}"), time: t, ..Default::default() }));
        }
        grid_of.push(g);
    }
    let sim = fit::Problem::new(tdef).and_then(|tp| tp.simulate_measurements(th));
    let (mut traj, mut resid) = (Map::new(), Map::new());
    let mut q = 0;
    for (ei, e) in old.exps.iter().enumerate() {
        let g = &grid_of[ei];
        traj.insert(e.id.clone(), match &sim {
            Ok(s) => {
                let mut m = Map::new();
                m.insert(if e.dose.is_some() { "dose" } else { "time" }.into(), json!(g));
                for o in &e.obs { m.insert(o.id.clone(), json!(s[q..q + g.len()])); q += g.len(); }
                Value::Object(m)
            }
            Err(ex) => json!({"time": [], "error": ex}),
        });
        let mut ro = Map::new();
        for (oi, o) in e.obs.iter().enumerate() {
            let mut v = vec![Value::Null; o.y.len()];
            if let Some(t) = &table { for (kk, _) in mp.at.iter().enumerate().filter(|(_, a)| a.0 == ei && a.1 == oi) { v[mp.at[kk].2] = json!(-t[kk][3]); } }
            ro.insert(o.id.clone(), json!(v));
        }
        resid.insert(e.id.clone(), Value::Object(ro));
    }
    let nf = run.fails.load(Relaxed);
    if nf > 0 { message += &format!("; {nf} evaluation(s) failed (simulation error or undefined observable) and were rejected by the optimizer"); }
    message += "; derivatives: exact forward sensitivities (engine fitting core)";
    let mut sig = Map::new();
    for ((ei, oi, _), s) in mp.sigma.iter().zip(&sigmas) {
        let e = &old.exps[*ei];
        sig.entry(e.id.clone()).or_insert_with(|| json!({}))[e.obs[*oi].id.as_str()] = json!(s);
    }
    let noise = match old.objective.as_str() {
        "sse" => "relative weights, rescaled by sqrt(weighted SSR / (N - k)) for the intervals",
        "wlsq" => "sigma = the given sd",
        _ if mp.sigma.is_empty() => "sigma = the given sd",
        _ => "sigma estimated per experiment and observable without sd (fitted jointly)",
    };
    json!({"status": status, "message": message, "parameters": params, "cost": cost, "rmse": rmse,
           "aic": ic.map(|c| num(c.0)), "aicc": ic.map(|c| num(c.1)), "bic": ic.map(|c| num(c.2)),
           "nEvals": run.evals.load(Relaxed), "nFailures": nf, "conditionNumber": cond, "starts": starts,
           "trajectories": traj, "residuals": resid, "nPoints": n, "objective": old.objective,
           "sigma": sig, "noise": noise, "derivatives": "sensitivities", "share": share, "noiseScale": num(scale),
           "ssr": wssr, "chi2": chi2.map(num), "r2": r2, "byObservable": by_obs,
           "ssr_aic": fmx.map(|c| num(c.0)), "ssr_aicc": fmx.map(|c| num(c.1)),
           "cov": fi.as_ref().map(|f| json!(f.cov.iter().enumerate().map(|(q, v)| if f.identifiable[q / np] && f.identifiable[q % np] { num(*v) } else { Value::Null }).collect::<Vec<_>>())), "corr": fi.as_ref().map(|f| nums(&f.corr))})
}

/// calib.importPetab: a PEtab problem (YAML; v1 or v2, read by the engine's `fit::petab::load`) as Hwacha's
/// problem, with the model's Antimony. Refused, with the reasons, where Hwacha's problem cannot hold it:
/// pre-equilibration, steady-state times, observable parameters, non-linear transformations, Laplace noise,
/// priors, estimated parameters that are not model ids (scalings, offsets), conditions set by estimated parameters
/// or formulas. Replicates (same condition, observable and time) become extra experiments `<condition>_rep<n>`.
pub fn import_petab(path: &str) -> Result<Value, String> {
    use std::collections::HashMap;
    let def = fit::petab::load(std::path::Path::new(path))?;
    let imp = hwacha_sbml_import::sbml_to_antimony(&def.sbml)?;
    let rr = hwacha_engine::load(&imp.antimony).map_err(|e| e.message)?;
    let floating = rr.floating_ids();
    // in PEtab a species with only substance units is its amount; Hwacha's observables read concentrations
    let (_, info) = hwacha_engine::roadrunner_nitro::sbml::from_sbml(&def.sbml).map_err(|e| e.to_string())?;
    let amounts: Vec<(regex::Regex, String)> = info.hosu.iter()
        .map(|s| (regex::Regex::new(&format!(r"\b{s}\b")).unwrap(), format!("({s}*{})", info.comp_of[s]))).collect();
    let expr = |f: &str| amounts.iter().fold(f.replace('^', "**"), |f, (re, x)| re.replace_all(&f, x.as_str()).into_owned());
    let model: Vec<String> = [floating.clone(), rr.boundary_ids(), rr.global_parameter_ids(), rr.compartment_ids()].concat();
    let (mut bad, mut notes): (Vec<String>, Vec<String>) = (vec![], imp.warnings);
    let par = |id: &str| def.params.iter().find(|p| p.id == id);
    // per measurement: Some(sd) given, None estimated; estimated noise parameters are not part of Hwacha's problem
    let mut est_noise: Vec<String> = vec![];
    let mut sd_of = |m: &Measurement, o: &ObservableDef, bad: &mut Vec<String>| -> Option<f64> {
        let f = o.noise_formula.trim();
        let v = if let Ok(x) = f.parse::<f64>() { V::Num(x) }
            else if f == format!("noiseParameter1_{}", o.id) { m.noise_parameters.first().cloned().unwrap_or(V::Num(f64::NAN)) }
            else { V::Par(f.to_string()) };
        match v {
            V::Num(x) if x > 0.0 => Some(x),
            V::Par(id) => match par(&id) {
                Some(p) if p.estimate => { if !est_noise.contains(&id) { est_noise.push(id); } None }
                Some(p) => Some(p.nominal),
                None => { bad.push(format!("observable {}: noise formula '{f}' is not a number or a parameter", o.id)); None }
            },
            _ => { bad.push(format!("observable {}: noise formula '{f}' is not a number or a parameter", o.id)); None }
        }
    };
    for o in &def.observables {
        if o.noise != Noise::Normal { bad.push(format!("observable {}: only normal noise", o.id)); }
        if o.transform != Scale::Lin { bad.push(format!("observable {}: only linear (lin) observables", o.id)); }
    }
    // experiments: (condition, replicate) in order of appearance; each holds (observable, time, value, sd)
    let mut exps: Vec<((String, usize), Vec<(usize, f64, f64, Option<f64>)>)> = vec![];
    let mut seen: HashMap<(String, String, u64), usize> = HashMap::new();
    for m in &def.measurements {
        if !m.preeq_condition.is_empty() { bad.push(format!("pre-equilibration ({})", m.preeq_condition)); continue; }
        if !m.time.is_finite() { bad.push("steady-state measurements (time inf)".into()); continue; }
        if !m.observable_parameters.is_empty() { bad.push(format!("observable parameters ({})", m.observable)); continue; }
        let Some(oi) = def.observables.iter().position(|o| o.id == m.observable) else { bad.push(format!("unknown observable {}", m.observable)); continue };
        let sd = sd_of(m, &def.observables[oi], &mut bad);
        let r = seen.entry((m.condition.clone(), m.observable.clone(), m.time.to_bits())).or_insert(0);
        let key = (m.condition.clone(), *r);
        *r += 1;
        match exps.iter_mut().find(|e| e.0 == key) {
            Some(e) => e.1.push((oi, m.time, m.value, sd)),
            None => exps.push((key, vec![(oi, m.time, m.value, sd)])),
        }
    }
    let mut experiments = vec![];
    for ((cond, rep), rows) in &exps {
        let mut t: Vec<f64> = rows.iter().map(|r| r.1).collect();
        t.sort_by(f64::total_cmp);
        t.dedup();
        let mut obs = Map::new();
        for oi in 0..def.observables.len() {
            let mine: Vec<_> = rows.iter().filter(|r| r.0 == oi).collect();
            if mine.is_empty() { continue; }
            let at = |r: &&(usize, f64, f64, Option<f64>)| t.iter().position(|x| *x == r.1).unwrap();
            let (mut vals, mut sd) = (vec![Value::Null; t.len()], vec![Value::Null; t.len()]);
            for r in &mine { vals[at(r)] = json!(r.2); sd[at(r)] = json!(r.3); }
            let known = mine.iter().all(|r| r.3.is_some());
            let o = &def.observables[oi];
            obs.insert(o.id.clone(), json!({"expr": expr(&o.formula), "values": vals, "sd": if known { json!(sd) } else { Value::Null }}));
        }
        let mut cmap = Map::new();
        for (target, v) in def.conditions.iter().find(|c| &c.0 == cond).map(|c| c.1.clone()).unwrap_or_default() {
            let x = match &v {
                V::Num(x) => *x,
                V::Par(id) => match par(id) { Some(p) if !p.estimate => p.nominal, _ => { bad.push(format!("condition {cond}: {target} set by estimated parameter {id}")); continue } },
                V::Expr(e) => { bad.push(format!("condition {cond}: {target} set by formula {e}")); continue }
            };
            if x.is_nan() { continue; }
            cmap.insert(if floating.contains(&target) { format!("init([{target}])") } else { target }, json!(x));
        }
        experiments.push(json!({"id": if *rep == 0 { cond.clone() } else { format!("{cond}_rep{}", rep + 1) }, "conditions": cmap, "time": t, "observables": obs}));
    }
    let mut params = vec![];
    for p in &def.params {
        if est_noise.contains(&p.id) { continue; }
        if !model.contains(&p.id) {
            if p.estimate { bad.push(format!("estimated parameter {} is not in the model (observable scalings and offsets are not part of Hwacha's problem)", p.id)); }
            continue;
        }
        if p.prior.is_some() && p.estimate { bad.push(format!("prior on {}", p.id)); }
        if p.scale == Scale::Log { notes.push(format!("{}: log scale read as log10 (same bounds and optimum)", p.id)); }
        let n = |v: f64| if v.is_finite() { json!(v) } else { Value::Null };
        params.push(json!({"id": p.id, "value": n(p.nominal), "lower": n(p.lb), "upper": n(p.ub), "scale": if p.scale == Scale::Lin { "lin" } else { "log10" },
                           "fit": p.estimate, "boundSource": "user"}));
    }
    bad.dedup();
    if !bad.is_empty() { return Err(format!("this PEtab problem does not fit Hwacha's calibration problem: {}", bad.join("; "))); }
    if !est_noise.is_empty() {
        notes.push(format!("noise parameter(s) {} estimated: Hwacha estimates one sigma per experiment and observable (PEtab: one per noise parameter)", est_noise.join(", ")));
    }
    if exps.iter().any(|e| e.0 .1 > 0) { notes.push("replicate measurements became extra experiments (<condition>_rep<n>)".into()); }
    let problem = json!({"experiments": experiments, "parameters": params, "objective": "gauss_nll", "method": "multistart",
                         "options": {"starts": 20, "sampler": "lhs", "seed": 0, "maxiter": null, "local": "trf"}});
    Ok(json!({"problem": problem, "antimony": imp.antimony, "notes": notes}))
}
